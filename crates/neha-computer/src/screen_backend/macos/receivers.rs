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
    pub(super) fn deliver_if_live(
        self,
        release: bool,
        mut observe: impl FnMut(i32) -> Result<Option<Self>, String>,
        authorize: impl FnOnce() -> Result<(), String>,
        send: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        if observe(self.pid)? == Some(self) {
            authorize()?;
            // Authorization can inspect the whole process tree. Recheck the
            // start time immediately before delivery to catch intervening exits.
            if observe(self.pid)? == Some(self) {
                return send();
            }
        }
        // A departed instance cannot have a held input. Its successor must
        // never receive the release. Observation errors above remain retryable.
        if release {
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
        let transition = match &event {
            ControlEvent::Key { keysym, pressed } => Some((Input::Key(*keysym), *pressed)),
            ControlEvent::Button { button, pressed } => Some((Input::Button(*button), *pressed)),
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
            Some((input, true)) => match self.0.get(&input) {
                Some(press) if !press.active => {
                    return Err("the previous input release is pending".into());
                }
                press => press.map(|p| p.receiver),
            },
            None if matches!(&event, ControlEvent::Pointer { .. }) => self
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
        for event in [button, key.clone()] {
            routes
                .deliver(
                    event.clone(),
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
        for event in [motion.clone(), key]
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
        let result = routes.deliver(
            button(false),
            || Ok(B),
            |saved| {
                assert_eq!(saved, A);
                saved.deliver_if_live(
                    true,
                    |_| Err("permission denied".into()),
                    || panic!("unverified"),
                    || panic!("unverified"),
                )
            },
        );
        assert!(result.is_err());
        assert_eq!(routes.drag_button(), None);
        assert!(
            routes
                .deliver(button(true), || Ok(B), |_| panic!("overwrote release debt"))
                .is_err()
        );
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

    #[test]
    fn departed_or_replaced_receiver_settles_a_release_without_delivery() {
        let reused = ProcessInstance {
            pid: A.pid,
            started: (100, 0),
        };
        let key = |pressed| ControlEvent::Key {
            keysym: 0xffe1,
            pressed,
        };
        for gone in [None, Some(reused)] {
            for during_authorization in [false, true] {
                let mut routes = Receivers::default();
                routes.deliver(key(true), || Ok(A), |_| Ok(())).unwrap();
                let mut observations =
                    [if during_authorization { Some(A) } else { gone }, gone].into_iter();
                routes
                    .deliver(
                        key(false),
                        || panic!("captured"),
                        |saved| {
                            saved.deliver_if_live(
                                true,
                                |_| Ok(observations.next().unwrap()),
                                || Ok(()),
                                || panic!("posted to departed receiver"),
                            )
                        },
                    )
                    .unwrap();
                routes
                    .deliver(
                        key(false),
                        || panic!("settled"),
                        |_| panic!("debt survived"),
                    )
                    .unwrap();
                routes
                    .deliver(
                        key(true),
                        || Ok(B),
                        |p| {
                            assert_eq!(p, B);
                            Ok(())
                        },
                    )
                    .unwrap();
            }
        }
    }
}
