//! Folders from the Windows Search index, for the folder jump (Ctrl+P).
//!
//! Windows Search is queried through its own provider (Search.CollatorDSO) with ADO, read-only.
//! The real path comes from System.ItemUrl: System.ItemPathDisplay is translated on a Korean
//! Windows ("C:\사용자\...\다운로드") and such a path doesn't exist on disk.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};
use windows::core::{IUnknown, Interface, BSTR, GUID, PCWSTR, VARIANT};
use windows::Win32::System::Com::{
    CLSIDFromProgID, CoCreateInstance, CoInitializeEx, IDispatch, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
    DISPATCH_FLAGS, DISPATCH_METHOD, DISPATCH_PROPERTYGET, DISPPARAMS,
};

/// How long a search waits for the index before going on without it.
const WAIT: Duration = Duration::from_millis(700);
/// At most this many rows are asked for (fman's TOP 5).
const TOP: usize = 5;
const USER_LOCALE: u32 = 0x0400;

pub struct Found {
    pub path: String,
    /// The name File Explorer shows (may be translated).
    pub name: String,
}

pub struct Index {
    ask: Sender<(u64, String)>,
    answers: Receiver<(u64, Vec<Found>)>,
    number: u64,
}

impl Index {
    pub fn new() -> Self {
        let (ask, asked) = channel::<(u64, String)>();
        let (tell, answers) = channel();
        std::thread::spawn(move || {
            // SAFETY: COM is initialised for this thread, which alone uses the connection.
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            let mut connection: Option<IDispatch> = None;
            while let Ok(mut request) = asked.recv() {
                // only the newest question still matters
                while let Ok(newer) = asked.try_recv() {
                    request = newer;
                }
                if connection.is_none() {
                    connection = connect().ok();
                }
                let found = match connection.as_ref().map(|c| query(c, &request.1)) {
                    Some(Ok(found)) => found,
                    _ => {
                        connection = None;
                        Vec::new()
                    }
                };
                if tell.send((request.0, found)).is_err() {
                    break;
                }
            }
        });
        Self { ask, answers, number: 0 }
    }

    /// Folders whose name starts with `prefix`; none when Windows Search is off or too slow.
    pub fn folders_starting_with(&mut self, prefix: &str) -> Vec<Found> {
        self.number += 1;
        if self.ask.send((self.number, prefix.to_string())).is_err() {
            return Vec::new();
        }
        let until = Instant::now() + WAIT;
        while let Ok((number, found)) = self.answers.recv_timeout(until.saturating_duration_since(Instant::now())) {
            if number == self.number {
                return found;
            }
        }
        Vec::new()
    }
}

/// `prefix` as the start of a LIKE pattern inside a quoted SQL string.
fn like_prefix(prefix: &str) -> String {
    let mut out = String::new();
    for c in prefix.chars() {
        match c {
            '%' | '_' | '[' | ']' | '^' => out.extend(['[', c, ']']),
            '\'' => out.push_str("''"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('%');
    out
}

/// "file:C:/Users/me" → "C:\Users\me", "file://server/share" → "\\server\share".
fn path_of_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file:")?;
    let rest = rest.strip_prefix("///").unwrap_or(rest);
    Some(rest.replace('/', "\\"))
}

/// Calls a method or reads a property of an automation object by its name.
fn call(object: &IDispatch, name: &str, how: DISPATCH_FLAGS, mut args: Vec<VARIANT>) -> windows::core::Result<VARIANT> {
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let names = [PCWSTR(wide.as_ptr())];
    args.reverse(); // automation takes its arguments last to first
    let params = DISPPARAMS { rgvarg: args.as_mut_ptr(), cArgs: args.len() as u32, ..Default::default() };
    let mut id = 0i32;
    let mut out = VARIANT::new();
    // SAFETY: names, args and the result live until both calls return.
    unsafe {
        object.GetIDsOfNames(&GUID::zeroed(), names.as_ptr(), 1, USER_LOCALE, &mut id)?;
        object.Invoke(id, &GUID::zeroed(), USER_LOCALE, how, &params, Some(&mut out), None, None)?;
    }
    Ok(out)
}

fn as_object(value: &VARIANT) -> windows::core::Result<IDispatch> {
    const VT_DISPATCH: u16 = 9;
    // SAFETY: the pointer is read only when the tag says it is an IDispatch, and is borrowed
    // from `value` just long enough for `cast` to take its own reference.
    unsafe {
        let inner = &value.as_raw().Anonymous.Anonymous;
        if inner.vt != VT_DISPATCH {
            return Err(windows::core::Error::empty());
        }
        let pointer = inner.Anonymous.pdispVal as *mut core::ffi::c_void;
        IUnknown::from_raw_borrowed(&pointer).ok_or_else(windows::core::Error::empty)?.cast()
    }
}

fn connect() -> windows::core::Result<IDispatch> {
    // SAFETY: plain COM activation with a NUL-terminated class name.
    let connection: IDispatch = unsafe {
        let class = CLSIDFromProgID(windows::core::w!("ADODB.Connection"))?;
        CoCreateInstance(&class, None, CLSCTX_INPROC_SERVER)?
    };
    let provider = "Provider=Search.CollatorDSO;Extended Properties='Application=Windows';";
    call(&connection, "Open", DISPATCH_METHOD, vec![VARIANT::from(provider)])?;
    Ok(connection)
}

fn query(connection: &IDispatch, prefix: &str) -> windows::core::Result<Vec<Found>> {
    let sql = format!(
        "SELECT TOP {} System.ItemUrl, System.ItemNameDisplay FROM SYSTEMINDEX \
         WHERE System.ItemType = 'Directory' AND System.ItemNameDisplay LIKE '{}' \
         ORDER BY System.ItemPathDisplay",
        TOP,
        like_prefix(prefix)
    );
    let records = as_object(&call(connection, "Execute", DISPATCH_METHOD, vec![VARIANT::from(sql.as_str())])?)?;
    let get = DISPATCH_FLAGS(DISPATCH_METHOD.0 | DISPATCH_PROPERTYGET.0);
    let mut found = Vec::new();
    while found.len() < TOP && !bool::try_from(&call(&records, "EOF", DISPATCH_PROPERTYGET, vec![])?)? {
        let fields = as_object(&call(&records, "Fields", DISPATCH_PROPERTYGET, vec![])?)?;
        let text = |column: i32| -> Option<String> {
            let field = as_object(&call(&fields, "Item", get, vec![VARIANT::from(column)]).ok()?).ok()?;
            let value = call(&field, "Value", DISPATCH_PROPERTYGET, vec![]).ok()?;
            BSTR::try_from(&value).ok().map(|b| b.to_string())
        };
        if let Some(path) = text(0).as_deref().and_then(path_of_url) {
            found.push(Found { path, name: text(1).unwrap_or_default() });
        }
        call(&records, "MoveNext", DISPATCH_METHOD, vec![])?;
    }
    let _ = call(&records, "Close", DISPATCH_METHOD, vec![]);
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_and_patterns() {
        assert_eq!(path_of_url("file:C:/Users/me").as_deref(), Some(r"C:\Users\me"));
        assert_eq!(path_of_url("file://nas/share/a").as_deref(), Some(r"\\nas\share\a"));
        assert_eq!(path_of_url("mapi://x"), None);
        assert_eq!(like_prefix("it's_100%"), "it''s[_]100[%]%");
    }
}
