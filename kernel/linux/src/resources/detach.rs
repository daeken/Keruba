//! Removing one execution owner is one dispatcher operation. Descriptor
//! tables, process membership and translation roots can reach zero on
//! different turns (close_range, thread exit and vfork respectively).

macro_rules! detach_source {
    ($data:ident, $step:ident, [$($visibility:tt)*]) => {
        $data! {
            pub(crate) struct Key<T> {
                slot: usize,
                generation: u64,
                kind: PhantomData<Marker<T>>,
            }

            impl<T> Key<T> {
                $($visibility)* const NONE: Self = Self {
                    slot: TASKS,
                    generation: 0,
                    kind: PhantomData,
                };
            }

            pub(crate) struct Pool<T> {
                entries: [Entry<T, TASKS>; TASKS],
            }

            pub(crate) struct Detached<V, F> {
                pub vm: Option<V>,
                pub files: Option<F>,
                pub last_thread: bool,
            }
        }

        $step! {
            pub(crate) fn detach<C, V, F>(
                slot: usize, members: &mut Members, context: &mut Option<C>,
                mm: &mut Key<V>, fds: &mut Key<F>,
                spaces: &mut Pool<V>, tables: &mut Pool<F>,
            ) -> (out: Option<Detached<V, F>>)
            [
                requires old(spaces).valid(), old(tables).valid(),
                ensures
                    out.is_some() == (slot < TASKS && old(members).owns(slot)
                        && old(context).is_some()
                        && old(spaces).holds(*old(mm)) && old(tables).holds(*old(fds))),
                    match out {
                        None => {
                            &&& *final(context) == *old(context)
                            &&& *final(members) == *old(members)
                            &&& *final(mm) == *old(mm) && *final(fds) == *old(fds)
                            &&& *final(spaces) == *old(spaces) && *final(tables) == *old(tables)
                        },
                        Some(released) => {
                            &&& final(context).is_none()
                            &&& final(members).bits == (old(members).bits & !(1u64 << slot))
                            &&& released.last_thread == (final(members).bits == 0)
                            &&& final(mm).vacant() && final(fds).vacant()
                            &&& old(spaces).withdrew(*old(mm), *final(spaces), released.vm)
                            &&& old(tables).withdrew(*old(fds), *final(tables), released.files)
                        },
                    },
            ]
            {
                // Check *both* generations, ownership and local custody
                // before changing any field. A remote context cannot exit.
                if slot >= TASKS || context.is_none()
                    || mm.slot >= TASKS || fds.slot >= TASKS
                    || !spaces.entries[mm.slot].live_key(mm.generation)
                    || !tables.entries[fds.slot].live_key(fds.generation)
                {
                    return None;
                }
                let remaining = members.retire(slot)?;
                let files = tables.entries[fds.slot].release(fds.generation);
                let vm = spaces.entries[mm.slot].release(mm.generation);
                *context = None;
                *members = remaining;
                *mm = Key::NONE;
                *fds = Key::NONE;
                Some(Detached { vm, files, last_thread: remaining.is_empty() })
            }
        }
    };
}
