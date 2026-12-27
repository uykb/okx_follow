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
-keepattributes Signature,InnerClasses,EnclosingMethod,*Annotation*,RuntimeVisibleAnnotations,RuntimeInvisibleAnnotations,AnnotationDefault

# Keep application classes (Activity, Service, Receiver, Worker, Plugin, secure store helpers).
-keep class com.uykb.okxsentinel.** { *; }

# Keep Capacitor 7 core, annotation classes (ionic-team/capacitor#8589), plugins, and Cordova bridge.
-keep @interface com.getcapacitor.** { *; }
-keep class com.getcapacitor.** { *; }
-keep interface com.getcapacitor.** { *; }
-keep class com.capacitorjs.plugins.** { *; }
-keep class org.apache.cordova.** { *; }

# Keep Capacitor plugins and reflective entry points.
-keep @com.getcapacitor.annotation.CapacitorPlugin class * { *; }
-keep public class * extends com.getcapacitor.Plugin { *; }
-keepclassmembers class * extends com.getcapacitor.Plugin {
    @com.getcapacitor.PluginMethod public void *(com.getcapacitor.PluginCall);
    @com.getcapacitor.annotation.PermissionCallback void *(com.getcapacitor.PluginCall);
    @com.getcapacitor.annotation.ActivityCallback void *(com.getcapacitor.PluginCall);
}

# Keep WebView JavaScript interfaces.
-keepclassmembers class * {
    @android.webkit.JavascriptInterface <methods>;
}

# Keep AndroidX runtime reflection targets (WorkManager, Biometric, SplashScreen).
-keep class androidx.work.impl.WorkDatabase_Impl { *; }
-keep class androidx.biometric.** { *; }
-keep class androidx.core.splashscreen.** { *; }
