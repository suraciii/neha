//! Android process context required by iroh's networking dependencies.
//!
//! `netdev` and `n0-dns-resolver` call [`ndk_context::android_context`] on
//! Android. The shell must initialize it before the first P2P call; otherwise
//! those crates abort the process.

use std::sync::OnceLock;

use jni::{
    EnvUnowned,
    errors::LogErrorAndDefault,
    objects::{JClass, JObject},
    refs::{Global, Reference as _},
};

/// Process-lifetime JNI global reference to the application context.
static CONTEXT: OnceLock<Global<JObject<'static>>> = OnceLock::new();
/// Serializes ndk-context's exactly-once initialization.
static INITIALIZED: OnceLock<()> = OnceLock::new();

/// JNI entry point for `ai.neha.android.p2p.P2pContext.initializeNative`.
#[allow(unsafe_code)]
#[unsafe(export_name = "Java_ai_neha_android_p2p_P2pContext_initializeNative")]
pub extern "system" fn initialize_native<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    context: JObject<'local>,
) {
    if context.is_null() {
        return;
    }
    env.with_env(|env| -> jni::errors::Result<()> {
        let vm = env.get_java_vm()?;
        let global = env.new_global_ref(context)?;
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
                    vm.get_raw().cast(),
                    context.as_raw().cast(),
                )
            };
        });
        Ok(())
    })
    .resolve::<LogErrorAndDefault>();
}
