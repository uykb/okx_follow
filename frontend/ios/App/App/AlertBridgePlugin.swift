import Foundation
import UIKit
import Security
import CryptoKit
import LocalAuthentication
import UserNotifications
import BackgroundTasks
import Capacitor

final class IosAlertManager: NSObject, URLSessionDataDelegate, UNUserNotificationCenterDelegate {
    static let shared = IosAlertManager()

    static let bgTaskIdentifier = "com.uykb.okxsentinel.alertRefresh"
    private static let tokenService = "com.uykb.okxsentinel.auth"
    private static let tokenAccount = "auth_token"
    private static let alertsEnabledPrefKey = "coinsent_ios_alerts_enabled"
    private static let apiBasePrefKey = "coinsent_ios_api_base"
    private static let lastAlertIdPrefKey = "coinsent_ios_last_alert_id"

    private let stateQueue = DispatchQueue(label: "com.uykb.okxsentinel.alertManager")
    private var urlSession: URLSession?
    private var sseTask: URLSessionDataTask?
    private var sseBuffer = Data()
    private var currentEventName = ""
    private var currentEventData = ""
    private var backoffSeconds: TimeInterval = 2.0
    private var reconnectWorkItem: DispatchWorkItem?
    private var bgGraceTaskId: UIBackgroundTaskIdentifier = .invalid
    private var bgTasksRegistered = false

    private(set) var isRunning = false
    private(set) var lastHttpCode = 0
    private(set) var lastError = ""
    private(set) var pendingRoute: String?

    weak var activePlugin: AlertBridgePlugin?

    private override init() {
        super.init()
    }

    var lastAlertId: Int64 {
        get { Int64(UserDefaults.standard.integer(forKey: Self.lastAlertIdPrefKey)) }
        set {
            let current = Int64(UserDefaults.standard.integer(forKey: Self.lastAlertIdPrefKey))
            if newValue > current {
                UserDefaults.standard.set(Int(newValue), forKey: Self.lastAlertIdPrefKey)
            }
        }
    }

    var isEnabled: Bool {
        if UserDefaults.standard.object(forKey: Self.alertsEnabledPrefKey) == nil {
            return true
        }
        return UserDefaults.standard.bool(forKey: Self.alertsEnabledPrefKey)
    }

    private func storedApiBase() -> String {
        (UserDefaults.standard.string(forKey: Self.apiBasePrefKey) ?? "")
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .trimmingCharacters(in: CharacterSet(charactersIn: "/"))
    }

    private func storedToken() -> String? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: Self.tokenService,
            kSecAttrAccount as String: Self.tokenAccount,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var item: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &item)
        guard status == errSecSuccess,
              let data = item as? Data,
              let token = String(data: data, encoding: .utf8),
              !token.isEmpty else {
            return nil
        }
        return token
    }

    func registerBackgroundTasks() {
        stateQueue.async { [weak self] in
            guard let self = self, !self.bgTasksRegistered else { return }
            self.bgTasksRegistered = true
            BGTaskScheduler.shared.register(forTaskWithIdentifier: Self.bgTaskIdentifier, using: nil) { task in
                guard let refreshTask = task as? BGAppRefreshTask else {
                    task.setTaskCompleted(success: false)
                    return
                }
                self.handleBackgroundRefresh(task: refreshTask)
            }
        }
    }

    func scheduleBackgroundRefresh() {
        guard isEnabled, !storedApiBase().isEmpty, storedToken() != nil else { return }
        let request = BGAppRefreshTaskRequest(identifier: Self.bgTaskIdentifier)
        request.earliestBeginDate = Date(timeIntervalSinceNow: 15 * 60)
        do {
            try BGTaskScheduler.shared.submit(request)
        } catch {
            // System may reject in simulator or when background refresh is disabled
        }
    }

    func start(apiBase: String?, token: String?) {
        UserDefaults.standard.set(true, forKey: Self.alertsEnabledPrefKey)
        if let base = apiBase?.trimmingCharacters(in: .whitespacesAndNewlines), !base.isEmpty {
            UserDefaults.standard.set(base.trimmingCharacters(in: CharacterSet(charactersIn: "/")), forKey: Self.apiBasePrefKey)
        }
        let effectiveToken = (token?.trimmingCharacters(in: .whitespacesAndNewlines)).flatMap { $0.isEmpty ? nil : $0 } ?? storedToken()
        let effectiveBase = storedApiBase()

        guard !effectiveBase.isEmpty, let tok = effectiveToken, !tok.isEmpty else {
            isRunning = false
            lastError = "缺少 API 地址或登录凭据"
            return
        }

        isRunning = true
        lastError = ""
        stateQueue.async { [weak self] in
            guard let self = self else { return }
            self.backoffSeconds = 2.0
            self.connectSseLocked(apiBase: effectiveBase, token: tok)
        }
        scheduleBackgroundRefresh()
    }

    func stop() {
        UserDefaults.standard.set(false, forKey: Self.alertsEnabledPrefKey)
        BGTaskScheduler.shared.cancel(taskRequestWithIdentifier: Self.bgTaskIdentifier)
        stateQueue.async { [weak self] in
            self?.disconnectSseLocked()
            self?.isRunning = false
        }
    }

    func handleDidEnterBackground() {
        scheduleBackgroundRefresh()
        guard isEnabled else { return }
        DispatchQueue.main.async { [weak self] in
            guard let self = self else { return }
            if self.bgGraceTaskId == .invalid {
                self.bgGraceTaskId = UIApplication.shared.beginBackgroundTask(withName: "CoinSentAlertGrace") { [weak self] in
                    self?.stateQueue.async {
                        self?.disconnectSseLocked()
                    }
                    self?.endBackgroundGraceTask()
                }
            }
        }
    }

    func handleDidBecomeActive() {
        endBackgroundGraceTask()
        guard isEnabled else { return }
        let base = storedApiBase()
        guard !base.isEmpty, let token = storedToken() else { return }
        stateQueue.async { [weak self] in
            guard let self = self else { return }
            if self.sseTask == nil {
                self.backoffSeconds = 2.0
                self.connectSseLocked(apiBase: base, token: token)
            }
        }
        pollOnce(apiBase: base, token: token, completion: nil)
    }

    private func endBackgroundGraceTask() {
        DispatchQueue.main.async { [weak self] in
            guard let self = self, self.bgGraceTaskId != .invalid else { return }
            UIApplication.shared.endBackgroundTask(self.bgGraceTaskId)
            self.bgGraceTaskId = .invalid
        }
    }

    func consumePendingRoute() -> String? {
        let route = pendingRoute
        pendingRoute = nil
        return route
    }

    private func ensureSessionLocked() -> URLSession {
        if let existing = urlSession {
            return existing
        }
        let cfg = URLSessionConfiguration.default
        cfg.requestCachePolicy = .reloadIgnoringLocalCacheData
        cfg.timeoutIntervalForRequest = 75
        cfg.timeoutIntervalForResource = 0
        let created = URLSession(configuration: cfg, delegate: self, delegateQueue: nil)
        urlSession = created
        return created
    }

    private func disconnectSseLocked() {
        reconnectWorkItem?.cancel()
        reconnectWorkItem = nil
        sseTask?.cancel()
        sseTask = nil
        sseBuffer.removeAll(keepingCapacity: false)
        currentEventName = ""
        currentEventData = ""
    }

    private func connectSseLocked(apiBase: String, token: String) {
        disconnectSseLocked()
        let sinceId = lastAlertId
        let urlStr = "\(apiBase)/api/v1/alerts/stream?since_id=\(sinceId)&limit=20"
        guard let url = URL(string: urlStr) else {
            isRunning = false
            lastError = "无效的 SSE 地址"
            return
        }
        var req = URLRequest(url: url)
        req.httpMethod = "GET"
        req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        req.setValue("text/event-stream", forHTTPHeaderField: "Accept")
        req.setValue("no-cache", forHTTPHeaderField: "Cache-Control")
        if sinceId > 0 {
            req.setValue("\(sinceId)", forHTTPHeaderField: "Last-Event-ID")
        }

        let session = ensureSessionLocked()
        let task = session.dataTask(with: req)
        sseTask = task
        isRunning = true
        task.resume()
    }

    private func scheduleReconnectLocked() {
        guard isEnabled else {
            isRunning = false
            return
        }
        let base = storedApiBase()
        guard !base.isEmpty, let token = storedToken() else {
            isRunning = false
            return
        }
        reconnectWorkItem?.cancel()
        let delay = backoffSeconds
        backoffSeconds = min(backoffSeconds * 2.0, 60.0)
        let work = DispatchWorkItem { [weak self] in
            guard let self = self, self.isEnabled else { return }
            self.connectSseLocked(apiBase: base, token: token)
        }
        reconnectWorkItem = work
        stateQueue.asyncAfter(deadline: .now() + delay, execute: work)
    }

    private func handleBackgroundRefresh(task: BGAppRefreshTask) {
        scheduleBackgroundRefresh()
        guard isEnabled else {
            task.setTaskCompleted(success: true)
            return
        }
        let base = storedApiBase()
        guard !base.isEmpty, let token = storedToken() else {
            task.setTaskCompleted(success: false)
            return
        }
        let workTask = URLSession.shared.dataTask(with: makePollRequest(apiBase: base, token: token)) { [weak self] data, response, error in
            guard let self = self else {
                task.setTaskCompleted(success: false)
                return
            }
            let ok = self.processPollResponse(data: data, response: response, error: error)
            task.setTaskCompleted(success: ok)
        }
        task.expirationHandler = {
            workTask.cancel()
        }
        workTask.resume()
    }

    private func makePollRequest(apiBase: String, token: String) -> URLRequest {
        let urlStr = "\(apiBase)/api/v1/alerts?since_id=\(lastAlertId)&limit=20"
        var req = URLRequest(url: URL(string: urlStr)!)
        req.httpMethod = "GET"
        req.timeoutInterval = 15
        req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        return req
    }

    private func pollOnce(apiBase: String, token: String, completion: ((Bool) -> Void)?) {
        guard URL(string: "\(apiBase)/api/v1/alerts?since_id=\(lastAlertId)&limit=20") != nil else {
            completion?(false)
            return
        }
        URLSession.shared.dataTask(with: makePollRequest(apiBase: apiBase, token: token)) { [weak self] data, response, error in
            let ok = self?.processPollResponse(data: data, response: response, error: error) ?? false
            completion?(ok)
        }.resume()
    }

    @discardableResult
    private func processPollResponse(data: Data?, response: URLResponse?, error: Error?) -> Bool {
        if let http = response as? HTTPURLResponse {
            stateQueue.async { [weak self] in
                self?.lastHttpCode = http.statusCode
            }
            if http.statusCode == 401 {
                handleUnauthorized()
                return false
            }
            guard (200...299).contains(http.statusCode) else {
                stateQueue.async { [weak self] in
                    self?.lastError = "HTTP \(http.statusCode)"
                }
                return false
            }
        }
        if let err = error {
            stateQueue.async { [weak self] in
                self?.lastError = err.localizedDescription
            }
            return false
        }
        guard let data = data,
              let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let payload = root["data"] as? [String: Any],
              let items = payload["items"] as? [[String: Any]] else {
            return true
        }
        for item in items {
            handleIncomingAlertDict(item)
        }
        if let latestId = payload["latest_id"] as? Int64, latestId > lastAlertId {
            lastAlertId = latestId
        } else if let latestInt = payload["latest_id"] as? Int, Int64(latestInt) > lastAlertId {
            lastAlertId = Int64(latestInt)
        }
        stateQueue.async { [weak self] in
            self?.lastError = ""
        }
        return true
    }

    private func handleUnauthorized() {
        stateQueue.async { [weak self] in
            self?.lastError = "登录凭据已失效 (401)"
            self?.disconnectSseLocked()
            self?.isRunning = false
        }
        DispatchQueue.main.async { [weak self] in
            self?.activePlugin?.emitAuthExpired()
        }
    }

    private func handleIncomingAlertDict(_ dict: [String: Any]) {
        let id: Int64
        if let v = dict["id"] as? Int64 {
            id = v
        } else if let v = dict["id"] as? Int {
            id = Int64(v)
        } else {
            return
        }
        if id <= 0 || id <= lastAlertId {
            return
        }
        lastAlertId = id
        let title = (dict["title"] as? String) ?? "CoinSent 提醒"
        let body = (dict["body"] as? String) ?? ""
        let severity = (dict["severity"] as? String) ?? "info"
        let route = (dict["route"] as? String) ?? "/alerts"
        postLocalNotification(id: id, title: title, body: body, severity: severity, route: route)
    }

    private func postLocalNotification(id: Int64, title: String, body: String, severity: String, route: String) {
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        content.sound = .default
        content.userInfo = ["route": route, "alert_id": id]
        if #available(iOS 15.0, *) {
            content.interruptionLevel = (severity == "critical" || severity == "warning") ? .timeSensitive : .active
        }
        let req = UNNotificationRequest(
            identifier: "coinsent-alert-\(id)",
            content: content,
            trigger: nil
        )
        UNUserNotificationCenter.current().add(req, withCompletionHandler: nil)
    }

    // MARK: - URLSessionDataDelegate (SSE)

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse, completionHandler: @escaping (URLSession.ResponseDisposition) -> Void) {
        if let http = response as? HTTPURLResponse {
            stateQueue.async { [weak self] in
                self?.lastHttpCode = http.statusCode
            }
            if http.statusCode == 401 {
                completionHandler(.cancel)
                handleUnauthorized()
                return
            }
            if (200...299).contains(http.statusCode) {
                stateQueue.async { [weak self] in
                    self?.backoffSeconds = 2.0
                    self?.lastError = ""
                }
            } else {
                stateQueue.async { [weak self] in
                    self?.lastError = "SSE HTTP \(http.statusCode)"
                }
            }
        }
        completionHandler(.allow)
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        stateQueue.async { [weak self] in
            guard let self = self, dataTask == self.sseTask else { return }
            self.sseBuffer.append(data)
            self.drainSseBufferLocked()
        }
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        stateQueue.async { [weak self] in
            guard let self = self, task == self.sseTask else { return }
            self.sseTask = nil
            if let err = error as NSError?, err.code == NSURLErrorCancelled {
                return
            }
            if let err = error {
                self.lastError = err.localizedDescription
            }
            self.scheduleReconnectLocked()
        }
    }

    private func drainSseBufferLocked() {
        let newline = Data([0x0A])
        while let range = sseBuffer.range(of: newline) {
            var lineData = sseBuffer.subdata(in: 0..<range.lowerBound)
            sseBuffer.removeSubrange(0..<range.upperBound)
            if lineData.last == 0x0D {
                lineData.removeLast()
            }
            guard let line = String(data: lineData, encoding: .utf8) else { continue }
            if line.isEmpty {
                if currentEventName == "alert" || (!currentEventData.isEmpty && currentEventName.isEmpty) {
                    if let jsonData = currentEventData.data(using: .utf8),
                       let dict = try? JSONSerialization.jsonObject(with: jsonData) as? [String: Any] {
                        handleIncomingAlertDict(dict)
                    }
                }
                currentEventName = ""
                currentEventData = ""
            } else if line.hasPrefix("event:") {
                currentEventName = String(line.dropFirst(6)).trimmingCharacters(in: .whitespaces)
            } else if line.hasPrefix("data:") {
                let piece = String(line.dropFirst(5)).trimmingCharacters(in: .whitespaces)
                currentEventData = currentEventData.isEmpty ? piece : (currentEventData + "\n" + piece)
            }
        }
    }

    // MARK: - UNUserNotificationCenterDelegate

    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        completionHandler([.banner, .list, .sound, .badge])
    }

    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        let userInfo = response.notification.request.content.userInfo
        if let route = userInfo["route"] as? String, !route.isEmpty {
            pendingRoute = route
            DispatchQueue.main.async { [weak self] in
                self?.activePlugin?.emitDeepLink(route: route)
            }
        }
        completionHandler()
    }
}

@objc(AlertBridgePlugin)
public class AlertBridgePlugin: CAPPlugin, CAPBridgedPlugin {
    public let identifier = "AlertBridgePlugin"
    public let jsName = "AlertBridge"
    public let pluginMethods: [CAPPluginMethod] = [
        CAPPluginMethod(name: "setSystemBarTheme", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "saveSecureToken", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "getSecureToken", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "clearSecureToken", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "getDevicePublicKey", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "signDeviceChallenge", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "deleteDeviceKey", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "startAlertService", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "stopAlertService", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "getAlertStatus", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "setPrivacyScreen", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "getSecurityPrefs", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "setBiometricLock", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "authenticateBiometric", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "getAppInfo", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "openBatterySettings", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "consumePendingRoute", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "getDiagnosticsSummary", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "exportDiagnostics", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "downloadAndInstallApk", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "openExternalUrl", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "readClipboard", returnType: CAPPluginReturnPromise),
    ]
    private static let tokenService = "com.uykb.okxsentinel.auth"
    private static let tokenAccount = "auth_token"
    private static let deviceKeyService = "com.uykb.okxsentinel.devicekey"
    private static let deviceKeyAccount = "device_p256_v1"
    private static let challengePrefix = "coinsent-auth-v1:"
    private static let biometricPrefKey = "coinsent_biometric_enabled"
    private static let privacyPrefKey = "coinsent_privacy_screen_enabled"
    private static let alertsEnabledPrefKey = "coinsent_ios_alerts_enabled"

    private var blurOverlay: UIVisualEffectView?
    private var pendingRoute: String?

    override public func load() {
        IosAlertManager.shared.activePlugin = self
        UNUserNotificationCenter.current().delegate = IosAlertManager.shared
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(handleWillResignActive),
            name: UIApplication.willResignActiveNotification,
            object: nil
        )
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(handleDidBecomeActive),
            name: UIApplication.didBecomeActiveNotification,
            object: nil
        )
    }

    func emitDeepLink(route: String) {
        notifyListeners("deepLink", data: ["route": route])
    }

    func emitAuthExpired() {
        notifyListeners("authExpired", data: [:])
    }

    deinit {
        NotificationCenter.default.removeObserver(self)
    }

    @objc private func handleWillResignActive() {
        guard UserDefaults.standard.bool(forKey: Self.privacyPrefKey) else { return }
        DispatchQueue.main.async { [weak self] in
            self?.showPrivacyOverlay()
        }
    }

    @objc private func handleDidBecomeActive() {
        DispatchQueue.main.async { [weak self] in
            self?.hidePrivacyOverlay()
        }
    }

    private func showPrivacyOverlay() {
        guard blurOverlay == nil,
              let window = bridge?.viewController?.view.window else { return }
        let blur = UIVisualEffectView(effect: UIBlurEffect(style: .systemUltraThinMaterial))
        blur.frame = window.bounds
        blur.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        window.addSubview(blur)
        blurOverlay = blur
    }

    private func hidePrivacyOverlay() {
        blurOverlay?.removeFromSuperview()
        blurOverlay = nil
    }

    // MARK: - Keychain Helpers

    private func saveKeychainData(_ data: Data, service: String, account: String) -> OSStatus {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        SecItemDelete(query as CFDictionary)
        var addQuery = query
        addQuery[kSecValueData as String] = data
        addQuery[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        return SecItemAdd(addQuery as CFDictionary, nil)
    }

    private func loadKeychainData(service: String, account: String) -> Data? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var item: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &item)
        guard status == errSecSuccess else { return nil }
        return item as? Data
    }

    private func deleteKeychainData(service: String, account: String) {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        SecItemDelete(query as CFDictionary)
    }

    private func base64UrlEncode(_ data: Data) -> String {
        return data.base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }

    private func getOrCreateP256PrivateKey() throws -> P256.Signing.PrivateKey {
        if let raw = loadKeychainData(service: Self.deviceKeyService, account: Self.deviceKeyAccount),
           let key = try? P256.Signing.PrivateKey(rawRepresentation: raw) {
            return key
        }
        let fresh = P256.Signing.PrivateKey()
        let status = saveKeychainData(
            fresh.rawRepresentation,
            service: Self.deviceKeyService,
            account: Self.deviceKeyAccount
        )
        if status != errSecSuccess {
            throw NSError(
                domain: "CoinSentKeychain",
                code: Int(status),
                userInfo: [NSLocalizedDescriptionKey: "Keychain write failed (\(status))"]
            )
        }
        return fresh
    }

    // MARK: - Plugin Methods

    @objc func setSystemBarTheme(_ call: CAPPluginCall) {
        let dark = call.getBool("dark") ?? false
        DispatchQueue.main.async { [weak self] in
            self?.bridge?.viewController?.overrideUserInterfaceStyle = dark ? .dark : .light
            if let window = self?.bridge?.viewController?.view.window {
                window.overrideUserInterfaceStyle = dark ? .dark : .light
            }
            call.resolve(["ok": true])
        }
    }

    @objc func saveSecureToken(_ call: CAPPluginCall) {
        let token = (call.getString("token") ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard !token.isEmpty, let data = token.data(using: .utf8) else {
            call.resolve(["ok": false])
            return
        }
        let status = saveKeychainData(data, service: Self.tokenService, account: Self.tokenAccount)
        call.resolve(["ok": status == errSecSuccess])
    }

    @objc func getSecureToken(_ call: CAPPluginCall) {
        guard let data = loadKeychainData(service: Self.tokenService, account: Self.tokenAccount),
              let token = String(data: data, encoding: .utf8),
              !token.isEmpty else {
            call.resolve(["token": NSNull()])
            return
        }
        call.resolve(["token": token])
    }

    @objc func clearSecureToken(_ call: CAPPluginCall) {
        deleteKeychainData(service: Self.tokenService, account: Self.tokenAccount)
        call.resolve(["ok": true])
    }

    @objc func getDevicePublicKey(_ call: CAPPluginCall) {
        do {
            let priv = try getOrCreateP256PrivateKey()
            let pubB64Url = base64UrlEncode(priv.publicKey.x963Representation)
            call.resolve(["publicKey": pubB64Url])
        } catch {
            call.reject("Failed to access device keypair: \(error.localizedDescription)")
        }
    }

    @objc func signDeviceChallenge(_ call: CAPPluginCall) {
        let challenge = (call.getString("challenge") ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard !challenge.isEmpty else {
            call.reject("challenge is required")
            return
        }
        do {
            let priv = try getOrCreateP256PrivateKey()
            let message = Self.challengePrefix + challenge
            guard let msgData = message.data(using: .utf8) else {
                call.reject("Invalid UTF-8 challenge")
                return
            }
            let sig = try priv.signature(for: msgData)
            let pubB64Url = base64UrlEncode(priv.publicKey.x963Representation)
            let sigB64Url = base64UrlEncode(sig.rawRepresentation)
            call.resolve([
                "publicKey": pubB64Url,
                "signature": sigB64Url,
            ])
        } catch {
            call.reject("Failed to sign challenge: \(error.localizedDescription)")
        }
    }

    @objc func deleteDeviceKey(_ call: CAPPluginCall) {
        deleteKeychainData(service: Self.deviceKeyService, account: Self.deviceKeyAccount)
        call.resolve(["ok": true])
    }

    @objc func startAlertService(_ call: CAPPluginCall) {
        let apiBase = call.getString("apiBase")
        let token = call.getString("token")
        IosAlertManager.shared.start(apiBase: apiBase, token: token)
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge]) { granted, _ in
            call.resolve([
                "running": IosAlertManager.shared.isRunning,
                "permissionGranted": granted,
            ])
        }
    }

    @objc func stopAlertService(_ call: CAPPluginCall) {
        IosAlertManager.shared.stop()
        call.resolve(["running": false])
    }

    @objc func getAlertStatus(_ call: CAPPluginCall) {
        let mgr = IosAlertManager.shared
        UNUserNotificationCenter.current().getNotificationSettings { settings in
            let granted = settings.authorizationStatus == .authorized || settings.authorizationStatus == .provisional
            call.resolve([
                "enabled": mgr.isEnabled,
                "running": mgr.isRunning,
                "permissionGranted": granted,
                "lastAlertId": mgr.lastAlertId,
                "lastHttpCode": mgr.lastHttpCode,
                "lastError": mgr.lastError,
                "ignoringBatteryOptimizations": true,
            ])
        }
    }

    @objc func setPrivacyScreen(_ call: CAPPluginCall) {
        let enabled = call.getBool("enabled") ?? false
        UserDefaults.standard.set(enabled, forKey: Self.privacyPrefKey)
        call.resolve(["enabled": enabled])
    }

    @objc func getSecurityPrefs(_ call: CAPPluginCall) {
        let ctx = LAContext()
        var err: NSError?
        let available = ctx.canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: &err)
        let bioEnabled = UserDefaults.standard.bool(forKey: Self.biometricPrefKey)
        let privacyEnabled = UserDefaults.standard.bool(forKey: Self.privacyPrefKey)
        call.resolve([
            "biometricAvailable": available,
            "biometricEnabled": bioEnabled,
            "privacyScreenEnabled": privacyEnabled,
        ])
    }

    @objc func setBiometricLock(_ call: CAPPluginCall) {
        let enabled = call.getBool("enabled") ?? false
        UserDefaults.standard.set(enabled, forKey: Self.biometricPrefKey)
        call.resolve(["enabled": enabled])
    }

    @objc func authenticateBiometric(_ call: CAPPluginCall) {
        let reason = call.getString("subtitle") ?? call.getString("title") ?? "请验证面容 ID 或锁屏密码"
        let ctx = LAContext()
        var err: NSError?
        guard ctx.canEvaluatePolicy(.deviceOwnerAuthentication, error: &err) else {
            call.resolve([
                "authenticated": false,
                "reason": err?.localizedDescription ?? "设备未启用生物识别或密码",
            ])
            return
        }
        ctx.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason) { success, authErr in
            DispatchQueue.main.async {
                if success {
                    call.resolve(["authenticated": true])
                } else {
                    call.resolve([
                        "authenticated": false,
                        "reason": authErr?.localizedDescription ?? "验证已取消",
                    ])
                }
            }
        }
    }

    @objc func getAppInfo(_ call: CAPPluginCall) {
        let info = Bundle.main.infoDictionary
        let versionName = (info?["CFBundleShortVersionString"] as? String) ?? "0.9.9"
        let buildStr = (info?["CFBundleVersion"] as? String) ?? "1"
        let versionCode = Int(buildStr) ?? 1
        let packageName = Bundle.main.bundleIdentifier ?? "com.uykb.okxsentinel"
        call.resolve([
            "versionName": versionName,
            "versionCode": versionCode,
            "packageName": packageName,
            "abi": "arm64-ios",
            "ignoringBatteryOptimizations": true,
        ])
    }

    @objc func openBatterySettings(_ call: CAPPluginCall) {
        let mode = call.getString("mode") ?? "request"
        if mode == "app_details" {
            DispatchQueue.main.async {
                if let url = URL(string: UIApplication.openSettingsURLString) {
                    UIApplication.shared.open(url, options: [:]) { ok in
                        call.resolve([
                            "ok": ok,
                            "usedDirectDialog": false,
                            "ignoringBatteryOptimizations": true,
                        ])
                    }
                } else {
                    call.resolve([
                        "ok": false,
                        "usedDirectDialog": false,
                        "ignoringBatteryOptimizations": true,
                    ])
                }
            }
        } else {
            call.resolve([
                "ok": true,
                "usedDirectDialog": false,
                "ignoringBatteryOptimizations": true,
            ])
        }
    }

    @objc func consumePendingRoute(_ call: CAPPluginCall) {
        let route = IosAlertManager.shared.consumePendingRoute() ?? pendingRoute
        pendingRoute = nil
        call.resolve(["route": route as Any])
    }

    @objc func getDiagnosticsSummary(_ call: CAPPluginCall) {
        let sysVer = UIDevice.current.systemVersion
        let model = UIDevice.current.model
        call.resolve([
            "summary": "iOS \(sysVer) (\(model)) · TrollStore Native Bridge Ready",
            "crashCount": 0,
            "logLines": 0,
        ])
    }

    @objc func exportDiagnostics(_ call: CAPPluginCall) {
        let sysVer = UIDevice.current.systemVersion
        call.resolve([
            "exported": false,
            "summary": "iOS \(sysVer) 暂无需导出原生日志",
        ])
    }

    @objc func downloadAndInstallApk(_ call: CAPPluginCall) {
        let rawUrl = (call.getString("apkUrl") ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard !rawUrl.isEmpty else {
            call.resolve(["started": false, "error": "缺少安装包链接"])
            return
        }
        let targetStr: String
        if rawUrl.hasPrefix("apple-magnifier://") {
            targetStr = rawUrl
        } else if rawUrl.lowercased().contains(".ipa") {
            let encoded = rawUrl.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) ?? rawUrl
            targetStr = "apple-magnifier://install?url=\(encoded)"
        } else {
            call.resolve(["started": false, "error": "iOS 请使用巨魔安装 .ipa 更新包"])
            return
        }
        guard let url = URL(string: targetStr) else {
            call.resolve(["started": false, "error": "无效的安装链接"])
            return
        }
        DispatchQueue.main.async {
            UIApplication.shared.open(url, options: [:]) { opened in
                call.resolve([
                    "started": opened,
                    "error": opened ? NSNull() : "无法呼起巨魔 (TrollStore)，请确认已安装巨魔并开启 URL Scheme",
                ])
            }
        }
    }

    @objc func openExternalUrl(_ call: CAPPluginCall) {
        let rawUrl = (call.getString("url") ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard !rawUrl.isEmpty, let url = URL(string: rawUrl) else {
            call.resolve(["opened": false])
            return
        }
        DispatchQueue.main.async {
            UIApplication.shared.open(url, options: [:]) { opened in
                call.resolve(["opened": opened])
            }
        }
    }

    @objc func readClipboard(_ call: CAPPluginCall) {
        DispatchQueue.main.async {
            let text = UIPasteboard.general.string ?? ""
            call.resolve(["text": text])
        }
    }
}
