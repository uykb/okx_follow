import Foundation
import UIKit
import Security
import CryptoKit
import LocalAuthentication
import UserNotifications
import Capacitor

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
        UserDefaults.standard.set(true, forKey: Self.alertsEnabledPrefKey)
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge]) { granted, _ in
            call.resolve([
                "running": true,
                "permissionGranted": granted,
            ])
        }
    }

    @objc func stopAlertService(_ call: CAPPluginCall) {
        UserDefaults.standard.set(false, forKey: Self.alertsEnabledPrefKey)
        call.resolve(["running": false])
    }

    @objc func getAlertStatus(_ call: CAPPluginCall) {
        let enabled = UserDefaults.standard.object(forKey: Self.alertsEnabledPrefKey) as? Bool ?? true
        UNUserNotificationCenter.current().getNotificationSettings { settings in
            let granted = settings.authorizationStatus == .authorized || settings.authorizationStatus == .provisional
            call.resolve([
                "enabled": enabled,
                "running": enabled,
                "permissionGranted": granted,
                "lastAlertId": 0,
                "lastHttpCode": 0,
                "lastError": "",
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
        let versionName = (info?["CFBundleShortVersionString"] as? String) ?? "0.9.6"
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
        let route = pendingRoute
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
