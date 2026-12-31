mod gateway;
mod identity;
mod packets;
#[path = "../../../Shared/private_udp.rs"]
pub mod private_udp;
mod relay;
mod session;

use anyhow::{Result, ensure};
use gateway::Gateway;
use jni::{
    JNIEnv,
    objects::{JByteArray, JClass, JIntArray, JLongArray, JObject, JString, JValue},
    sys::{jboolean, jbyteArray, jint, jlong, jstring},
};
use std::{
    io,
    os::fd::{FromRawFd, OwnedFd, RawFd},
    path::Path,
    ptr,
    sync::atomic::Ordering,
};

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_fastway_android_Native_request(
    mut env: JNIEnv,
    _: JClass,
    directory: JString,
) -> jbyteArray {
    let mut request = || -> Result<jbyteArray> {
        let directory: String = env.get_string(&directory)?.into();
        let bytes = identity::request(Path::new(&directory))?;
        Ok(env.byte_array_from_slice(&bytes)?.into_raw())
    };
    request().unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_fastway_android_Native_subscriptionAddress(
    mut env: JNIEnv,
    _: JClass,
    directory: JString,
    name: JString,
) -> jbyteArray {
    let mut read = || -> Result<jbyteArray> {
        let directory: String = env.get_string(&directory)?.into();
        let name: String = env.get_string(&name)?.into();
        let address = fastway_core::mobile::subscription_address(Path::new(&directory), &name)?;
        Ok(env.byte_array_from_slice(address.as_bytes())?.into_raw())
    };
    read().unwrap_or(ptr::null_mut())
}

fn load(
    env: &mut JNIEnv,
    directory: JString,
    ip: JString,
    ports: JIntArray,
    client: JByteArray,
    ca: JByteArray,
) -> Result<Gateway> {
    let directory: String = env.get_string(&directory)?.into();
    let ip: String = env.get_string(&ip)?.into();
    ensure!(
        env.get_array_length(&client)? <= 65536 && env.get_array_length(&ca)? <= 65536,
        "certificate too large"
    );
    ensure!(env.get_array_length(&ports)? == 4, "invalid ports");
    let mut numbers = [0; 4];
    env.get_int_array_region(&ports, 0, &mut numbers)?;
    Gateway::load(
        Path::new(&directory),
        &ip,
        numbers,
        &env.convert_byte_array(client)?,
        &env.convert_byte_array(ca)?,
    )
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_fastway_android_Native_validate(
    mut env: JNIEnv,
    _: JClass,
    directory: JString,
    ip: JString,
    ports: JIntArray,
    client: JByteArray,
    ca: JByteArray,
) -> jboolean {
    load(&mut env, directory, ip, ports, client, ca)
        .is_ok()
        .into()
}

fn duplicate(fd: RawFd) -> io::Result<OwnedFd> {
    let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if copy < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(copy) })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_fastway_android_Native_lastConnect(_: JNIEnv, _: JClass) -> jint {
    gateway::LAST_CONNECT.load(Ordering::Relaxed)
}

fn progress(env: &mut JNIEnv, callback: &JObject, attempt: i32) -> Result<bool> {
    Ok(env
        .call_method(callback, "onStage", "(I)Z", &[JValue::Int(attempt)])?
        .z()?)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_fastway_android_Native_runPrivate(
    mut env: JNIEnv,
    _: JClass,
    root: JString,
    identity: JString,
    generation: jlong,
    ip: JString,
    ports: JIntArray,
    client: JByteArray,
    ca: JByteArray,
    tun: jint,
    cancel: jint,
    callback: JObject,
) -> jint {
    let run = || -> Result<session::Exit> {
        let root: String = env.get_string(&root)?.into();
        let gateway = load(&mut env, identity, ip, ports, client, ca)?;
        session::run(
            Path::new(&root),
            generation,
            Some(gateway),
            tun,
            cancel,
            |attempt| progress(&mut env, &callback, attempt),
        )
    };
    run().map_or(1, |exit| exit as jint)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_fastway_android_Native_command(
    mut env: JNIEnv,
    _: JClass,
    directory: JString,
    generation: jlong,
    request: JString,
    data: JByteArray,
) -> jstring {
    let command = || -> Result<jstring> {
        let directory: String = env.get_string(&directory)?.into();
        let request: String = env.get_string(&request)?.into();
        ensure!(
            request.len() <= 128 * 1024 && env.get_array_length(&data)? <= 8 << 20,
            "too large"
        );
        let reply = session::command(
            Path::new(&directory),
            generation,
            request,
            env.convert_byte_array(data)?,
        )?;
        Ok(env.new_string(reply)?.into_raw())
    };
    command().unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_fastway_android_Native_runCore(
    mut env: JNIEnv,
    _: JClass,
    directory: JString,
    generation: jlong,
    tun: jint,
    cancel: jint,
    callback: JObject,
) -> jint {
    let mut run = || -> Result<session::Exit> {
        let directory: String = env.get_string(&directory)?.into();
        session::run(
            Path::new(&directory),
            generation,
            None,
            tun,
            cancel,
            |attempt| progress(&mut env, &callback, attempt),
        )
    };
    run().map_or(1, |exit| exit as jint)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_fastway_android_Native_traffic(
    env: JNIEnv,
    _: JClass,
    generation: jlong,
    totals: JLongArray,
) -> jboolean {
    session::traffic(generation)
        .is_some_and(|values| {
            matches!(env.get_array_length(&totals), Ok(2))
                && env.set_long_array_region(&totals, 0, &values).is_ok()
        })
        .into()
}
