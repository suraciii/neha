//! Android process context required by iroh's networking dependencies.
//!
//! `netdev` and `n0-dns-resolver` call [`ndk_context::android_context`] on
//! Android. The shell must initialize it before the first P2P call; otherwise
//! those crates abort the process.

use std::sync::OnceLock;

use jni::{JNIEnv, objects::GlobalRef};

/// Process-lifetime JNI global reference to the application context.
static CONTEXT: OnceLock<GlobalRef> = OnceLock::new();
/// Serializes ndk-context's exactly-once initialization.
static INITIALIZED: OnceLock<()> = OnceLock::new();

/// JNI entry point for `ai.neha.android.p2p.P2pContext.initializeNative`.
#[allow(unsafe_code)]
#[unsafe(export_name = "Java_ai_neha_android_p2p_P2pContext_initializeNative")]
pub extern "system" fn initialize_native(
    env: JNIEnv<'_>,
    _class: jni::objects::JClass<'_>,
    context: jni::objects::JObject<'_>,
) {
    if context.as_raw().is_null() {
        return;
    }
    let Ok(vm) = env.get_java_vm() else {
        return;
    };
    let Ok(global) = env.new_global_ref(context) else {
        return;
    };
    // The first global reference wins. A concurrent caller's extra reference is
    // dropped, while the winner remains pinned for the process lifetime.
    let _ = CONTEXT.set(global);
    let _ = INITIALIZED.get_or_init(|| {
        let context = CONTEXT.get().expect("the Android context was stored");
        // SAFETY: `vm` is the live JavaVM obtained from this JNI environment,
        // and `context` is a JNI global reference held in a process-lifetime
        // `OnceLock`. `INITIALIZED` guarantees ndk-context's exactly-once call.
        unsafe {
            ndk_context::initialize_android_context(
                vm.get_java_vm_pointer().cast(),
                context.as_raw().cast(),
            )
        };
    });
}
