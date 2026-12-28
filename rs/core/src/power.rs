//! Keep the Mac awake during active requests without preventing display sleep.
use core_foundation::{
    base::TCFType,
    string::{CFString, CFStringRef},
};
use std::sync::Mutex;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(
        kind: CFStringRef,
        level: u32,
        name: CFStringRef,
        id: *mut u32,
    ) -> i32;
    fn IOPMAssertionRelease(id: u32) -> i32;
}

struct State {
    enabled: bool,
    tasks: usize,
    assertion: Option<u32>,
}

static STATE: Mutex<State> = Mutex::new(State {
    enabled: false,
    tasks: 0,
    assertion: None,
});

impl State {
    fn reconcile(&mut self) {
        if self.enabled && self.tasks != 0 {
            if self.assertion.is_none() {
                let kind = CFString::new("PreventUserIdleSystemSleep");
                let reason = CFString::new("Neutron Studio RS active request");
                let mut id = 0;
                // SAFETY: Both strings and the output slot live through the synchronous call.
                let result = unsafe {
                    IOPMAssertionCreateWithName(
                        kind.as_concrete_TypeRef(),
                        255,
                        reason.as_concrete_TypeRef(),
                        &mut id,
                    )
                };
                if result == 0 {
                    self.assertion = Some(id);
                }
            }
        } else if let Some(id) = self.assertion.take() {
            // SAFETY: Only successful creations are stored. Removing the ID releases it once.
            unsafe {
                IOPMAssertionRelease(id);
            }
        }
    }
}

pub fn has_activity() -> bool {
    STATE.lock().unwrap().tasks != 0
}

pub fn set_enabled(enabled: bool) {
    let mut state = STATE.lock().unwrap();
    state.enabled = enabled;
    state.reconcile();
}

#[must_use]
pub struct Activity(());

impl Activity {
    pub fn begin() -> Self {
        let mut state = STATE.lock().unwrap();
        state.tasks += 1;
        state.reconcile();
        Self(())
    }
}

impl Drop for Activity {
    fn drop(&mut self) {
        let mut state = STATE.lock().unwrap();
        state.tasks -= 1;
        state.reconcile();
    }
}
