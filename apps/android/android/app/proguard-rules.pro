# Project-specific ProGuard / R8 rules for Neha Android.
#
# Keep Capacitor plugin classes and annotated plugin/activity/permission
# callbacks invoked reflectively by Capacitor's Bridge.
-keep @com.getcapacitor.annotation.CapacitorPlugin class ai.neha.android.** { *; }
-keep class ai.neha.android.NehaSpacePlugin { *; }
-keepclassmembers class ai.neha.android.** {
    @com.getcapacitor.PluginMethod <methods>;
    @com.getcapacitor.annotation.ActivityCallback <methods>;
    @com.getcapacitor.annotation.PermissionCallback <methods>;
}

# Keep the direct-access P2P JNI/JNA/UniFFI boundary and DirectNative facade
# invoked reflectively by NativeDirectBridgeFacade and natively by libneha_p2p_ffi.so.
-keep class ai.neha.android.p2p.** { *; }
-keepclassmembers class ai.neha.android.p2p.** { *; }
