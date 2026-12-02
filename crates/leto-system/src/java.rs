//! Android's Java side, which some of what the app asks of the system is
//! only reached through.

use jni::{
    JNIEnv, JavaVM,
    errors::Result,
    objects::{JClass, JObject, JValue},
};

/// Runs `work` with the app's Java side, and clears what Java threw so
/// that the next call into Java does not fail for it.
pub fn with_java<T>(work: impl FnOnce(&mut JNIEnv<'_>, &JObject<'_>) -> Result<T>) -> Result<T> {
    let context = ndk_context::android_context();
    // SAFETY: android-activity hands ndk-context the app's Java VM and a
    // global reference to its context, both alive as long as the app.
    let vm = unsafe { JavaVM::from_raw(context.vm().cast())? };
    let mut env = vm.attach_current_thread()?;
    // SAFETY: as above; the reference is never deleted here.
    let app = unsafe { JObject::from_raw(context.context().cast()) };
    let result = env.with_local_frame(16, |env| work(env, &app));
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    result
}

/// The version of Android's API the phone runs, `Build.VERSION.SDK_INT`;
/// 0 when Java does not say.
pub fn sdk() -> i32 {
    static SDK: std::sync::OnceLock<i32> = std::sync::OnceLock::new();
    *SDK.get_or_init(|| {
        with_java(|env, _| env.get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?.i())
            .unwrap_or_else(|error| {
                log::warn!("the version of Android is unknown: {error}");
                0
            })
    })
}

/// Asks the app's own Java class, `re.leto.app.Screen`, to turn something
/// of the window on or off. Android only changes a window on the thread
/// that draws it, which that class goes to: the answer comes in Android's
/// log, not here.
pub fn screen(what: &str, on: bool) -> Result<()> {
    with_java(|env, activity| {
        let class = screen_class(env, activity)?;
        env.call_static_method(
            class,
            what,
            "(Landroid/app/Activity;Z)V",
            &[JValue::Object(activity), JValue::Bool(u8::from(on))],
        )?;
        Ok(())
    })
}

/// What the keyboard on the screen typed into the app's own text field
/// since the last call (`re.leto.app.Screen.typed`): characters, `'\u{8}'`
/// for one rubbed out, `'\n'` for the keyboard's Enter.
pub fn typed() -> Result<String> {
    with_java(|env, activity| {
        let class = screen_class(env, activity)?;
        let typed = env.call_static_method(class, "typed", "()Ljava/lang/String;", &[])?.l()?;
        let typed = jni::objects::JString::from(typed);
        Ok(env.get_string(&typed)?.into())
    })
}

/// The app's own Java class, `re.leto.app.Screen`.
fn screen_class<'local>(
    env: &mut JNIEnv<'local>,
    activity: &JObject<'_>,
) -> Result<JClass<'local>> {
    // The app's classes are the activity's to find: a thread Rust started
    // only knows Android's own.
    let loader =
        env.call_method(activity, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
    let name = env.new_string("re.leto.app.Screen")?;
    let class = env
        .call_method(
            &loader,
            "loadClass",
            "(Ljava/lang/String;)Ljava/lang/Class;",
            &[JValue::Object(&name)],
        )?
        .l()?;
    Ok(JClass::from(class))
}
