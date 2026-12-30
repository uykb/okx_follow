#import <Foundation/Foundation.h>
#import <Capacitor/Capacitor.h>

CAP_PLUGIN(AlertBridgePlugin, "AlertBridge",
    CAP_PLUGIN_METHOD(setSystemBarTheme, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(saveSecureToken, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(getSecureToken, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(clearSecureToken, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(getDevicePublicKey, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(signDeviceChallenge, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(deleteDeviceKey, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(startAlertService, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(stopAlertService, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(getAlertStatus, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(setPrivacyScreen, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(getSecurityPrefs, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(setBiometricLock, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(authenticateBiometric, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(getAppInfo, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(openBatterySettings, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(consumePendingRoute, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(getDiagnosticsSummary, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(exportDiagnostics, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(downloadAndInstallApk, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(openExternalUrl, CAPPluginReturnPromise);
    CAP_PLUGIN_METHOD(readClipboard, CAPPluginReturnPromise);
)
