//! Desktop notifications through org.freedesktop.Notifications (D-Bus).

use std::collections::HashMap;
use std::sync::Mutex;

use zbus::zvariant::Value;

static PAIRING_ID: Mutex<u32> = Mutex::new(0);

fn call(summary: &str, body: &str, replaces: u32, critical: bool) -> Option<u32> {
    let conn = zbus::blocking::Connection::session().ok()?;
    let mut hints: HashMap<&str, Value> = HashMap::new();
    hints.insert("desktop-entry", Value::from("br.com.padwing"));
    if critical {
        hints.insert("urgency", Value::from(2u8));
    }
    let actions: Vec<&str> = Vec::new();
    let reply = conn
        .call_method(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"),
            "Notify",
            &("Padwing", replaces, "br.com.padwing", summary, body, actions, hints, if critical { 0i32 } else { 6000i32 }),
        )
        .ok()?;
    reply.body().deserialize::<u32>().ok()
}

/// Sends a notification off the async runtime. `pairing` keeps the id so
/// it can be closed when pairing ends.
pub fn send(summary: &str, body: &str, pairing: bool) {
    let (s, b) = (summary.to_string(), body.to_string());
    std::thread::spawn(move || {
        let replaces = if pairing { *PAIRING_ID.lock().unwrap() } else { 0 };
        if let Some(id) = call(&s, &b, replaces, pairing) {
            if pairing {
                *PAIRING_ID.lock().unwrap() = id;
            }
        }
    });
}

pub fn close_pairing() {
    let id = std::mem::take(&mut *PAIRING_ID.lock().unwrap());
    if id == 0 {
        return;
    }
    std::thread::spawn(move || {
        if let Ok(conn) = zbus::blocking::Connection::session() {
            let _ = conn.call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "CloseNotification",
                &(id,),
            );
        }
    });
}
