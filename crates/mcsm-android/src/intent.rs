//! Fichier transmis par Android au lancement : « Ouvrir avec MCSM » (`VIEW`) ou
//! « Partager → MCSM » (`SEND`).
//!
//! `NativeActivity` ne reçoit pas `onNewIntent` : un fichier ouvert alors que MCSM tourne déjà
//! n'arrive pas jusqu'ici. L'assistant le signale à l'utilisateur.

use jni::objects::{JObject, JString};
use jni::{Env, JValue, JavaVM, jni_sig, jni_str};
use mcsm_core::{tr, trf};
use winit::platform::android::activity::AndroidApp;

use crate::pack::MAX_PACK;

type Received = Result<(String, Vec<u8>), String>;

/// Fichier reçu avec l'intention de lancement, s'il y en a un.
pub fn received(app: &AndroidApp) -> Option<Received> {
    // SAFETY: pointeurs fournis par `android-activity`, valides tant que l'activité existe ;
    // la lecture se fait au démarrage, avant que l'interface ne tourne.
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
    let activity = app.activity_as_ptr().cast::<jni::sys::_jobject>();
    vm.attach_current_thread(|env| -> jni::errors::Result<Option<Received>> {
        // SAFETY: la référence à l'activité reste valide pendant cet appel.
        let activity = unsafe { env.as_cast_raw::<JObject>(&activity)? };
        read_intent(env, &activity)
    })
    .unwrap_or_else(|error| {
        Some(Err(trf!(
            "lecture du fichier impossible : {error}",
            "cannot read the file: {error}"
        )))
    })
}

fn string(env: &Env<'_>, obj: JObject<'_>) -> jni::errors::Result<Option<String>> {
    if obj.is_null() {
        return Ok(None);
    }
    let text = env.cast_local::<JString>(obj)?;
    text.try_to_string(env).map(Some)
}

fn read_intent(env: &mut Env<'_>, activity: &JObject<'_>) -> jni::errors::Result<Option<Received>> {
    let intent = env
        .call_method(
            activity,
            jni_str!("getIntent"),
            jni_sig!("()Landroid/content/Intent;"),
            &[],
        )?
        .l()?;
    if intent.is_null() {
        return Ok(None);
    }
    let action = env
        .call_method(
            &intent,
            jni_str!("getAction"),
            jni_sig!("()Ljava/lang/String;"),
            &[],
        )?
        .l()?;
    let uri = match string(env, action)?.as_deref() {
        Some("android.intent.action.VIEW") => env
            .call_method(
                &intent,
                jni_str!("getData"),
                jni_sig!("()Landroid/net/Uri;"),
                &[],
            )?
            .l()?,
        Some("android.intent.action.SEND") => {
            let key = env.new_string("android.intent.extra.STREAM")?;
            env.call_method(
                &intent,
                jni_str!("getParcelableExtra"),
                jni_sig!("(Ljava/lang/String;)Landroid/os/Parcelable;"),
                &[JValue::Object(&key)],
            )?
            .l()?
        }
        _ => return Ok(None),
    };
    if uri.is_null() {
        return Ok(None);
    }
    let resolver = env
        .call_method(
            activity,
            jni_str!("getContentResolver"),
            jni_sig!("()Landroid/content/ContentResolver;"),
            &[],
        )?
        .l()?;
    // Le nom n'est qu'indicatif : en cas d'échec, l'archive reste lisible.
    let name = display_name(env, &resolver, &uri).unwrap_or_else(|_| {
        env.exception_clear();
        None
    });
    let stream = env
        .call_method(
            &resolver,
            jni_str!("openInputStream"),
            jni_sig!("(Landroid/net/Uri;)Ljava/io/InputStream;"),
            &[JValue::Object(&uri)],
        )?
        .l()?;
    if stream.is_null() {
        return Ok(Some(Err(
            tr!("fichier illisible", "unreadable file").to_owned()
        )));
    }
    let bytes = read_all(env, &stream);
    let _ = env.call_method(&stream, jni_str!("close"), jni_sig!("()V"), &[]);
    let name = name.unwrap_or_else(|| "modpack.mrpack".to_owned());
    Ok(Some(bytes?.map(|bytes| (name, bytes))))
}

/// Nom affiché du fichier (`OpenableColumns.DISPLAY_NAME`).
fn display_name(
    env: &mut Env<'_>,
    resolver: &JObject<'_>,
    uri: &JObject<'_>,
) -> jni::errors::Result<Option<String>> {
    let column = env.new_string("_display_name")?;
    let class = env.find_class(jni_str!("java/lang/String"))?;
    let columns = env.new_object_array(1, &class, &column)?;
    let null = JObject::null();
    let cursor = env
        .call_method(
            resolver,
            jni_str!("query"),
            jni_sig!(
                "(Landroid/net/Uri;[Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;Ljava/lang/String;)Landroid/database/Cursor;"
            ),
            &[
                JValue::Object(uri),
                JValue::Object(&columns),
                JValue::Object(&null),
                JValue::Object(&null),
                JValue::Object(&null),
            ],
        )?
        .l()?;
    if cursor.is_null() {
        return Ok(None);
    }
    let first = env
        .call_method(&cursor, jni_str!("moveToFirst"), jni_sig!("()Z"), &[])?
        .z()?;
    let name = if first {
        let value = env
            .call_method(
                &cursor,
                jni_str!("getString"),
                jni_sig!("(I)Ljava/lang/String;"),
                &[JValue::Int(0)],
            )?
            .l()?;
        string(env, value)?
    } else {
        None
    };
    env.call_method(&cursor, jni_str!("close"), jni_sig!("()V"), &[])?;
    Ok(name)
}

/// Lit le flux par blocs de 64 Kio, sans dépasser [`MAX_PACK`].
fn read_all(
    env: &mut Env<'_>,
    stream: &JObject<'_>,
) -> jni::errors::Result<Result<Vec<u8>, String>> {
    const BLOCK: usize = 64 * 1024;
    let buffer = env.new_byte_array(BLOCK)?;
    let mut chunk = vec![0_i8; BLOCK];
    let mut bytes = Vec::new();
    loop {
        let read = env
            .call_method(
                stream,
                jni_str!("read"),
                jni_sig!("([B)I"),
                &[JValue::Object(buffer.as_ref())],
            )?
            .i()?;
        // -1 : fin du flux.
        let Ok(read) = usize::try_from(read) else {
            break;
        };
        let Some(part) = chunk.get_mut(..read) else {
            break;
        };
        buffer.get_region(env, 0, part)?;
        bytes.extend(part.iter().map(|b| b.cast_unsigned()));
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_PACK {
            return Ok(Err(trf!(
                "fichier trop gros (plus de {} Mio)",
                "file too large (more than {} MiB)",
                MAX_PACK / 1024 / 1024
            )));
        }
    }
    Ok(Ok(bytes))
}
