# Add project specific ProGuard rules here.
# You can control the set of applied configuration files using the
# proguardFiles setting in build.gradle.
#
# For more details, see
#   http://developer.android.com/guide/developing/tools/proguard.html

# If your project uses WebView with JS, uncomment the following
# and specify the fully qualified class name to the JavaScript interface
# class:
#-keepclassmembers class fqcn.of.javascript.interface.for.webview {
#   public *;
#}

# Preserve line numbers and annotations for Capacitor reflection & crash diagnostics.
-keepattributes SourceFile,LineNumberTable
-keepattributes Signature,*Annotation*

# Keep application classes (Activity, Service, Receiver, Worker, Plugin, secure store helpers).
-keep class com.uykb.okxsentinel.** { *; }

# Keep Capacitor plugins and reflective entry points.
-keep @com.getcapacitor.annotation.CapacitorPlugin class * { *; }
-keepclassmembers class * extends com.getcapacitor.Plugin {
    @com.getcapacitor.PluginMethod public void *(com.getcapacitor.PluginCall);
    @com.getcapacitor.annotation.PermissionCallback public void *(com.getcapacitor.PluginCall);
}
