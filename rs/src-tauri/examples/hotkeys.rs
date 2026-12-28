//! Opt-in macOS registration check. Carbon events are sent solely to this process.
#[path = "../src/quick/hotkeys.rs"]
mod hotkeys;

use neutron_core::store::Store;
use serde_json::json;
use std::{
    cell::RefCell,
    ffi::c_void,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
    ptr,
    rc::Rc,
};

type Handle = *mut c_void;
#[repr(C)]
struct Id {
    signature: u32,
    number: u32,
}
#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> Handle;
    fn CreateEvent(
        allocator: Handle,
        class: u32,
        kind: u32,
        time: f64,
        flags: u32,
        out: *mut Handle,
    ) -> i32;
    fn SetEventParameter(event: Handle, key: u32, kind: u32, size: u32, value: *const Id) -> i32;
    fn SendEventToEventTarget(event: Handle, target: Handle) -> i32;
    fn ReleaseEvent(event: Handle);
}

const ASSISTANT: &str = "shortcut.quick_assistant.toggle";
const APPLICATION: &str = "shortcut.app.window.show";
const DOWN: u32 = 5;
const UP: u32 = 6;

fn event(kind: u32, number: u32) {
    let id = Id {
        signature: u32::from_be_bytes(*b"NRsq"),
        number,
    };
    let mut reference = ptr::null_mut();
    // SAFETY: the ID and event remain valid until synchronous local dispatch returns.
    unsafe {
        assert_eq!(
            CreateEvent(
                ptr::null_mut(),
                u32::from_be_bytes(*b"keyb"),
                kind,
                0.,
                0,
                &mut reference
            ),
            0
        );
        assert_eq!(
            SetEventParameter(
                reference,
                u32::from_be_bytes(*b"----"),
                u32::from_be_bytes(*b"hkid"),
                size_of::<Id>() as u32,
                &id
            ),
            0
        );
        let status = SendEventToEventTarget(reference, GetApplicationEventTarget());
        ReleaseEvent(reference);
        assert_eq!(status, 0, "Carbon event {kind} for registration {number}");
    }
}

fn configure(db: &Store, enabled: bool, main: bool) {
    let shortcut =
        |key: &str| json!({"binding":["Ctrl","Alt","Shift","CommandOrControl",key],"enabled":true});
    let rows = [
        (hotkeys::ENABLED.to_owned(), json!(enabled)),
        (ASSISTANT.into(), shortcut("F18")),
        (
            APPLICATION.into(),
            if main {
                shortcut("F19")
            } else {
                json!({"enabled":false, "binding":[]})
            },
        ),
    ];
    db.patch_records("preferences", &rows.into_iter().collect(), &[])
        .unwrap();
}

fn check(
    db: &Store,
    actions: &Rc<RefCell<Vec<&'static str>>>,
    active: &[&str],
    conflicts: &[&str],
) {
    let calls = actions.clone();
    let result = hotkeys::register(db, move |key| calls.borrow_mut().push(key)).unwrap();
    println!("pid={} {result}", std::process::id());
    assert_eq!(result, json!({"active":active,"conflicts":conflicts}));
}

fn competitor() -> std::process::Child {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .arg("--conflict")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut status = String::new();
    BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut status)
        .unwrap();
    print!("{status}");
    assert!(status.contains(r#""conflicts":["shortcut.quick_assistant.toggle"]"#));
    child
}

fn main() {
    let Some(mode) = std::env::args().nth(1) else {
        println!("--run registers Ctrl+Option+Shift+Command+F18 and F19 briefly.");
        return;
    };
    let db = Store::open(Path::new(":memory:")).unwrap();
    assert!(!hotkeys::enabled(&db, hotkeys::CLIPBOARD).unwrap());
    let actions = Rc::new(RefCell::new(Vec::new()));
    configure(&db, true, false);
    match mode.as_str() {
        "--conflict" => {
            check(&db, &actions, &[], &[ASSISTANT]);
            std::io::stdout().flush().unwrap();
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).unwrap();
            assert_eq!(line.trim(), "retry");
            check(&db, &actions, &[ASSISTANT], &[]);
        }
        "--recovery" => {
            configure(&db, true, true);
            check(&db, &actions, &[ASSISTANT, APPLICATION], &[]);
        }
        "--run" => {
            check(&db, &actions, &[ASSISTANT], &[]);
            let mut contender = competitor();
            event(DOWN, 1);
            event(DOWN, 1);
            event(UP, 1);
            event(DOWN, 1);
            event(UP, 1);
            println!("repeated + released: {:?}", actions.borrow());
            assert_eq!(*actions.borrow(), [ASSISTANT, ASSISTANT]);
            configure(&db, true, true);
            check(&db, &actions, &[ASSISTANT, APPLICATION], &[]);
            event(DOWN, 2);
            event(UP, 2);
            event(DOWN, 1);
            check(&db, &actions, &[ASSISTANT, APPLICATION], &[]);
            event(DOWN, 1);
            event(UP, 1);
            println!("sync during press: {:?}", actions.borrow());
            let expected = [ASSISTANT, ASSISTANT, APPLICATION, ASSISTANT];
            assert_eq!(*actions.borrow(), expected);
            configure(&db, false, true);
            check(&db, &actions, &[APPLICATION], &[]);
            event(DOWN, 1);
            event(UP, 1);
            println!("disabled assistant: {:?}", actions.borrow());
            assert_eq!(*actions.borrow(), expected);
            writeln!(contender.stdin.as_mut().unwrap(), "retry").unwrap();
            let outcome = contender.wait_with_output().unwrap();
            print!("{}", String::from_utf8(outcome.stdout).unwrap());
            assert!(outcome.status.success());
            configure(&db, true, true);
            check(&db, &actions, &[ASSISTANT, APPLICATION], &[]);
            event(DOWN, 1);
            event(UP, 1);
            assert_eq!(*actions.borrow(), expected);
            event(DOWN, 3);
            event(UP, 3);
            assert_eq!(
                *actions.borrow(),
                [ASSISTANT, ASSISTANT, APPLICATION, ASSISTANT, ASSISTANT]
            );
            // Move the assistant to the combination previously owned by the main window.
            let moved = db.record("preferences", APPLICATION).unwrap().unwrap();
            db.patch_records(
                "preferences",
                &[(ASSISTANT.into(), moved)].into_iter().collect(),
                &[APPLICATION.into()],
            )
            .unwrap();
            check(&db, &actions, &[ASSISTANT], &[]);
            for id in [2, 3, 4] {
                event(DOWN, id);
                event(UP, id);
            }
            assert_eq!(&actions.borrow()[5..], &[ASSISTANT]);
            println!("rebound F19: one assistant action, no stale actions");
            configure(&db, false, false);
            check(&db, &actions, &[], &[]);
            hotkeys::clear();
            assert!(
                Command::new(std::env::current_exe().unwrap())
                    .arg("--recovery")
                    .status()
                    .unwrap()
                    .success()
            );
            println!("all keys released; verified both combinations in a fresh process");
        }
        _ => panic!("invalid option"),
    }
    hotkeys::clear();
}
