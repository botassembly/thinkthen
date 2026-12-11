#![cfg(test)]
#![allow(
    unsafe_code,
    reason = "exercise native handle ownership through public exports"
)]
//! Snapshots remain owned while calls outlive clients, and cancelled calls settle.
#[path = "../../loopback/src/lib.rs"]
pub mod loopback;
use std::{
    mem::size_of,
    ptr,
    sync::{Mutex, mpsc},
};
use thinkthen_ffi::*;

/// Open a client from settings JSON through the typed settings.
unsafe fn client(settings: &str) -> *mut ClientHandle {
    let mut opened = ptr::null_mut();
    let mut client = ptr::null_mut();
    // SAFETY: the counted settings and the exclusive outputs live until return.
    unsafe {
        assert_eq!(
            thinkthen_settings_from_json(
                settings.as_ptr(),
                settings.len(),
                &mut opened,
                ptr::null_mut()
            ),
            0
        );
        assert_eq!(
            thinkthen_client_open(opened, &mut client, ptr::null_mut()),
            0
        );
        thinkthen_settings_free(opened);
    }
    client
}

/// Open a decide call on client, send it one record and end its input.
unsafe fn ask(client: *mut ClientHandle) -> *mut CallHandle {
    let mut question = ptr::null_mut();
    let mut call = ptr::null_mut();
    // SAFETY: the client is live; every output is exclusive and freed or returned.
    unsafe {
        assert_eq!(
            thinkthen_question_new(1, b"Ready?".as_ptr(), 6, &mut question, ptr::null_mut()),
            0
        );
        assert_eq!(
            thinkthen_call_open_question(
                client,
                question,
                ptr::null(),
                2,
                &mut call,
                ptr::null_mut()
            ),
            0
        );
        thinkthen_question_free(question);
        let mut row: HostRow = std::mem::zeroed();
        row.struct_size = size_of::<HostRow>() as u32;
        assert_eq!(
            thinkthen_call_next(call, &mut row, ptr::null_mut()),
            THINKTHEN_NEEDS_INPUT
        );
        assert_eq!(
            thinkthen_call_send_text(call, b"evidence".as_ptr(), 8, ptr::null_mut()),
            0
        );
        thinkthen_call_end_input(call);
    }
    call
}

/// Read the client's usage once its calls have settled, through the general call.
unsafe fn settled(client: *mut ClientHandle) -> serde_json::Value {
    let request = br#"{"operation":"usage","settled":true}"#;
    let mut call = ptr::null_mut();
    let mut result = Buffer::default();
    // SAFETY: the client is live; the call and buffer are freed once.
    unsafe {
        assert_eq!(
            thinkthen_general_open(
                client,
                request.as_ptr(),
                request.len(),
                &mut call,
                ptr::null_mut()
            ),
            0
        );
        assert_eq!(
            thinkthen_general_next(call, &mut result, ptr::null_mut()),
            0
        );
        let usage =
            serde_json::from_slice(std::slice::from_raw_parts(result.data, result.len)).unwrap();
        thinkthen_buffer_free(&mut result);
        thinkthen_general_free(call);
        usage
    }
}

#[test]
fn copied_native_usage_survives_client_free_during_an_active_call() {
    let (arrived, observed) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let blocked = Mutex::new(blocked);
    let server = loopback::Loopback::start(move |_| {
        arrived.send(()).unwrap();
        blocked.lock().unwrap().recv().unwrap();
        loopback::Reply::json(200, &serde_json::json!({"answers":{"q1":{"type":"noul","noul":0.9}},"usage":{"input_tokens":9,"output_tokens":0}}))
    }).unwrap();
    let settings =
        serde_json::json!({"backend":"systemone","url":server.base(),"api_key":loopback::KEY})
            .to_string();
    // SAFETY: handles remain live until their sole free; output buffers own their bytes.
    unsafe {
        let client = client(&settings);
        let call = ask(client);
        observed.recv().unwrap();
        let mut typed = HostUsage {
            struct_size: size_of::<HostUsage>() as u32,
            ..HostUsage::default()
        };
        assert_eq!(
            thinkthen_client_usage_values(client, &mut typed, ptr::null_mut()),
            0
        );
        assert_eq!(typed.attempts, 1);
        assert_eq!(typed.active_calls, 1);
        assert_eq!(typed.active_attempts, 1);
        thinkthen_client_free(client);
        release.send(()).unwrap();
        let mut row: HostRow = std::mem::zeroed();
        row.struct_size = size_of::<HostRow>() as u32;
        assert_eq!(thinkthen_call_next(call, &mut row, ptr::null_mut()), 0);
        thinkthen_row_free(&mut row);
        assert_eq!(thinkthen_call_next(call, &mut row, ptr::null_mut()), 1);
        thinkthen_row_free(&mut row);
        thinkthen_call_free(call);
        assert_eq!(typed.attempts, 1, "the copy outlives its client");
    }
}

#[test]
fn cancelled_dropped_calls_settle_without_waiting_for_server_reply() {
    let (arrived, observed) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let blocked = Mutex::new(blocked);
    let server = loopback::Loopback::start(move |_| {
        arrived.send(()).unwrap();
        blocked.lock().unwrap().recv().unwrap();
        loopback::Reply::json(200, &serde_json::json!({}))
    })
    .unwrap();
    let settings =
        serde_json::json!({"backend":"systemone","url":server.base(),"api_key":loopback::KEY})
            .to_string();
    // SAFETY: exclusive live handles and sized output; no dead handle is queried.
    unsafe {
        let client = client(&settings);
        let call = ask(client);
        observed.recv().unwrap();
        thinkthen_call_free(call);
        let usage = settled(client);
        assert_eq!(usage["active_calls"], 0);
        assert_eq!(usage["active_attempts"], 0);
        assert_eq!(usage["attempts"], 1);
        assert_eq!(usage["input_tokens"]["unknown_attempts"], 1);
        assert_eq!(usage["input_tokens"]["reported"], 0);
        thinkthen_client_free(client);
        release.send(()).unwrap();
    }
}
