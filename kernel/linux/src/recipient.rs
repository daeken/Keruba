//! CPU 0 keeps this identity with the suspended context. It never goes
//! into the hardware mailbox. A matching worker ticket identifies the
//! borrowed context. This record identifies where it can be put back.

macro_rules! recipient_source {
    ($data:ident, $methods:ident) => {
        $data! {
            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            pub(crate) struct Recipient {
                pub cpu: usize,
                pub task: usize,
                pub tid: i32,
                pub leader: usize,
                pub pid: i32,
                pub vm: usize,
                pub generation: u64,
            }

            // Keep the identity of both the logical VM and its current
            // translation root. A sole-owner exec can replace the latter
            // without changing the former, the TID or the principal.
            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            pub(crate) struct Choice {
                pub owner: Recipient,
                pub principal: u64,
                pub root: usize,
                pub root_generation: u64,
            }
        }

        $methods! {
            impl Recipient {
                pub fn take<T, S>(
                    selected: Option<Self>,
                    thread: &mut Option<T>,
                    root: &mut Option<S>,
                ) -> (out: Option<(Self, T, S)>)
                [
                    ensures
                        out.is_some() == (selected.is_some() && old(thread).is_some() && old(root).is_some()),
                        match out {
                            None => *final(thread) == *old(thread) && *final(root) == *old(root),
                            Some((owner, t, s)) => {
                                &&& selected == Some(owner)
                                &&& *old(thread) == Some(t)
                                &&& *old(root) == Some(s)
                                &&& final(thread).is_none() && final(root).is_none()
                            },
                        },
                ]
                {
                    let owner = selected?;
                    if thread.is_none() || root.is_none() {
                        return None;
                    }
                    Some((owner, thread.take().unwrap(), root.take().unwrap()))
                }

                pub fn restore<T, S>(
                    self,
                    current: Option<Self>,
                    thread: &mut Option<T>,
                    root: &mut Option<S>,
                    pair: (T, S),
                ) -> (out: Result<(), (T, S)>)
                [
                    ensures
                        out.is_ok() == (current == Some(self) && old(thread).is_none() && old(root).is_none()),
                        match out {
                            Ok(()) => *final(thread) == Some(pair.0) && *final(root) == Some(pair.1),
                            Err(returned) => {
                                &&& returned == pair
                                &&& *final(thread) == *old(thread)
                                &&& *final(root) == *old(root)
                            },
                        },
                ]
                {
                    let Some(now) = current else {
                        return Err(pair);
                    };
                    if self.cpu != now.cpu
                        || self.task != now.task
                        || self.tid != now.tid
                        || self.leader != now.leader
                        || self.pid != now.pid
                        || self.vm != now.vm
                        || self.generation != now.generation
                        || thread.is_some()
                        || root.is_some()
                    {
                        return Err(pair);
                    }
                    *thread = Some(pair.0);
                    *root = Some(pair.1);
                    Ok(())
                }
            }
        }
    };
}

// Recheck the captured winner after servicing signals. Only the target
// CPU can change at placement. Registers (e.g. a signal frame) may differ.
macro_rules! choice_source {
    ($methods:ident) => {
        $methods! {
            impl Choice {
                pub fn admit(self, current: Option<Self>, cpu: usize) -> (out: Option<Self>)
                [
                    ensures
                        out.is_some() == (current == Some(self)),
                        match out {
                            None => true,
                            Some(placed) => placed == Choice {
                                owner: Recipient { cpu, ..self.owner }, ..self
                            },
                        },
                ]
                {
                    let now = current?;
                    if self.owner.cpu != now.owner.cpu
                        || self.owner.task != now.owner.task
                        || self.owner.tid != now.owner.tid
                        || self.owner.leader != now.owner.leader
                        || self.owner.pid != now.owner.pid
                        || self.owner.vm != now.owner.vm
                        || self.owner.generation != now.owner.generation
                        || self.principal != now.principal
                        || self.root != now.root
                        || self.root_generation != now.root_generation
                    {
                        return None;
                    }
                    Some(Choice { owner: Recipient { cpu, ..self.owner }, ..self })
                }
            }
        }
    };
}

macro_rules! runtime_choice {
    (impl $ty:ident {
        $vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block
    }) => {
        impl $ty {
            $vis fn $name($($args)*) -> $ret $body
        }
    };
}

macro_rules! runtime_data {
    ($($items:item)*) => { $($items)* };
}

macro_rules! runtime_methods {
    (impl $ty:ident {
        $($vis:vis fn $name:ident<$t:ident, $s:ident> ($($args:tt)*) -> ($out:ident : $ret:ty)
            [$($contract:tt)*] $body:block)*
    }) => {
        impl $ty {
            $($vis fn $name<$t, $s>($($args)*) -> $ret $body)*
        }
    };
}

recipient_source!(runtime_data, runtime_methods);
choice_source!(runtime_choice);

#[cfg(test)]
mod tests {
    use super::Recipient;

    const A: Recipient = Recipient {
        cpu: 2,
        task: 3,
        tid: 11,
        leader: 1,
        pid: 7,
        vm: 4,
        generation: 42,
    };

    // The real context and root cannot be copied or cloned.
    #[derive(PartialEq, Eq, Debug)]
    struct Thread(u64);
    #[derive(PartialEq, Eq, Debug)]
    struct Root(u64);

    #[test]
    fn both_parts_move_together_only_for_a_selected_owner() {
        for flags in 0..8 {
            let selected = (flags & 1 != 0).then_some(A);
            let mut thread = (flags & 2 != 0).then_some(Thread(12));
            let mut space = (flags & 4 != 0).then_some(Root(15));
            let got = Recipient::take(selected, &mut thread, &mut space);
            if flags == 7 {
                let (owner, t, s) = got.unwrap();
                assert_eq!(owner, A);
                assert_eq!((&t, &s), (&Thread(12), &Root(15)));
                assert!(thread.is_none() && space.is_none());
                assert_eq!(
                    owner.restore(selected, &mut thread, &mut space, (t, s)),
                    Ok(())
                );
            } else {
                assert!(got.is_none());
            }
            assert_eq!(thread, (flags & 2 != 0).then_some(Thread(12)));
            assert_eq!(space, (flags & 4 != 0).then_some(Root(15)));
        }
    }

    #[test]
    fn a_recycled_slot_or_replaced_vm_cannot_receive_an_old_context() {
        for changed in [
            None,
            Some(Recipient { cpu: 3, ..A }),
            Some(Recipient { task: 2, ..A }),
            Some(Recipient { tid: 12, ..A }),
            Some(Recipient { leader: 0, ..A }),
            Some(Recipient { pid: 9, ..A }),
            Some(Recipient { vm: 5, ..A }),
            Some(Recipient {
                generation: 43,
                ..A
            }),
        ] {
            let (mut thread, mut root) = (None, None);
            let result = A.restore(changed, &mut thread, &mut root, (Thread(9), Root(7)));
            assert_eq!(result, Err((Thread(9), Root(7))));
            assert!(thread.is_none() && root.is_none());
        }
    }

    #[test]
    fn a_second_return_cannot_overwrite_either_destination() {
        for flags in 1..4 {
            let mut thread = (flags & 1 != 0).then_some(Thread(5));
            let mut space = (flags & 2 != 0).then_some(Root(6));
            let result = A.restore(Some(A), &mut thread, &mut space, (Thread(9), Root(7)));
            assert_eq!(result, Err((Thread(9), Root(7))));
            assert_eq!(thread, (flags & 1 != 0).then_some(Thread(5)));
            assert_eq!(space, (flags & 2 != 0).then_some(Root(6)));
        }
    }
}
