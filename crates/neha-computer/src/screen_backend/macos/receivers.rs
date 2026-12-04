//! CGEventPostToPid addresses each event individually. Pair a press and its
//! releases with the same process lifetime even if focus or z-order changes.
use std::collections::BTreeMap;

use crate::channel::ControlEvent;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ProcessInstance {
    pub(super) pid: i32,
    pub(super) started: (u64, u64),
}

impl ProcessInstance {
    pub(super) fn verify(self, current: Self) -> Result<(), String> {
        if self == current {
            Ok(())
        } else {
            Err("the Local input process instance changed".into())
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Input {
    Key(u32),
    Button(u8),
}

struct Press {
    receiver: ProcessInstance,
    active: bool,
}

#[derive(Default)]
pub(super) struct Receivers(BTreeMap<Input, Press>);

impl Receivers {
    // Match the CG drag type to the very same button we use for addressing.
    pub(super) fn drag_button(&self) -> Option<u8> {
        self.0.iter().find_map(|(input, press)| match input {
            Input::Button(button) if press.active => Some(*button),
            _ => None,
        })
    }

    pub(super) fn deliver(
        &mut self,
        event: ControlEvent,
        current: impl FnOnce() -> Result<ProcessInstance, String>,
        post_verified: impl FnOnce(ProcessInstance) -> Result<(), String>,
    ) -> Result<(), String> {
        let transition = match event {
            ControlEvent::Key { keysym, pressed } => Some((Input::Key(keysym), pressed)),
            ControlEvent::Button { button, pressed } => Some((Input::Button(button), pressed)),
            _ => None,
        };
        let captured = match transition {
            Some((input, false)) => {
                let Some(press) = self.0.get_mut(&input) else {
                    return Ok(());
                };
                // A denied up can be retried by cleanup. In the meantime it
                // must not influence a new gesture or its mouse-drag type.
                press.active = false;
                Some(press.receiver)
            }
            Some((input, true)) => self.0.get(&input).filter(|p| p.active).map(|p| p.receiver),
            None if matches!(event, ControlEvent::Pointer { .. }) => self
                .drag_button()
                .map(|b| self.0[&Input::Button(b)].receiver),
            None => None,
        };
        let receiver = match captured {
            Some(receiver) => receiver,
            None => current()?,
        };
        post_verified(receiver)?;
        match transition {
            Some((input, true)) => {
                self.0.insert(
                    input,
                    Press {
                        receiver,
                        active: true,
                    },
                );
            }
            Some((input, false)) => {
                self.0.remove(&input);
            }
            None => (),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen_driver::HeldInput;

    const A: ProcessInstance = ProcessInstance {
        pid: 41,
        started: (10, 1),
    };
    const B: ProcessInstance = ProcessInstance {
        pid: 42,
        started: (10, 2),
    };

    #[test]
    fn drag_repeat_and_cleanup_reach_the_original_receiver() {
        let mut routes = Receivers::default();
        let mut held = HeldInput::default();
        let button = ControlEvent::Button {
            button: 1,
            pressed: true,
        };
        let key = ControlEvent::Key {
            keysym: 0xffe1,
            pressed: true,
        };
        let motion = ControlEvent::Pointer { x: 640, y: 300 };
        let mut posted = Vec::new();
        for event in [button, key] {
            routes
                .deliver(
                    event,
                    || Ok(A),
                    |p| {
                        posted.push(p);
                        Ok(())
                    },
                )
                .unwrap();
            held.record(event);
        }
        // B is now under the cursor and owns keyboard focus. Replay the real
        // releases that disconnect cleanup generates, then move once more.
        for event in [motion, key]
            .into_iter()
            .chain(held.releases())
            .chain([motion])
        {
            routes
                .deliver(
                    event,
                    || Ok(B),
                    |p| {
                        posted.push(p);
                        Ok(())
                    },
                )
                .unwrap();
        }
        assert_eq!(posted, [A, A, A, A, A, A, B]);
    }

    #[test]
    fn denied_release_rechecks_original_instance_and_never_falls_back() {
        let mut routes = Receivers::default();
        let button = |pressed| ControlEvent::Button { button: 1, pressed };
        routes.deliver(button(true), || Ok(A), |_| Ok(())).unwrap();
        let replacement = ProcessInstance {
            pid: A.pid,
            started: (100, 0),
        };
        let result = routes.deliver(
            button(false),
            || Ok(B),
            |saved| {
                assert_eq!(saved, A);
                saved.verify(replacement)
            },
        );
        assert!(result.is_err());
        assert_eq!(routes.drag_button(), None);
        routes
            .deliver(
                button(false),
                || panic!("must use captured receiver"),
                |p| {
                    assert_eq!(p, A);
                    Ok(())
                },
            )
            .unwrap();
        routes
            .deliver(
                button(false),
                || panic!("already released"),
                |_| panic!("duplicate up"),
            )
            .unwrap();
    }
}
