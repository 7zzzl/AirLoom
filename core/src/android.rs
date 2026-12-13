//! Android JNI bootstrap.
//!
//! iroh reads the system DNS configuration through JNI via `ndk-context`. A
//! plain `cdylib` loaded by JNA never initializes that context, so DNS queries
//! panic with "android context was not initialized" and the endpoint falls back
//! to hard-coded nameservers. Kotlin calls this method from `Application.onCreate`
//! before the core client is created.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use jni::objects::JObject;
use jni::JNIEnv;

static READY: AtomicBool = AtomicBool::new(false);

#[no_mangle]
#[allow(non_snake_case)]
pub extern "system" fn Java_com_airloom_app_NativeContext_initializeNative(
    env: JNIEnv,
    _this: JObject,
    application_context: JObject,
) {
    if READY.swap(true, Ordering::SeqCst) {
        return;
    }

    let vm = match env.get_java_vm() {
        Ok(vm) => vm,
        Err(_) => {
            READY.store(false, Ordering::SeqCst);
            return;
        }
    };
    let context = match env.new_global_ref(application_context) {
        Ok(context) => context,
        Err(_) => {
            READY.store(false, Ordering::SeqCst);
            return;
        }
    };

    unsafe {
        iroh::dns::install_android_jni_context(
            vm.get_java_vm_pointer() as *mut c_void,
            context.as_obj().as_raw() as *mut c_void,
        );
    }

    // The context pointer is stored process-wide by ndk-context; it must stay
    // alive until the process exits.
    std::mem::forget(context);
}
