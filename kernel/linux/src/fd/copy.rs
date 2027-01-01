//! A new descriptor table needs one extra reference per live descriptor,
//! including aliases. Check every index, then all the additions, before
//! modifying any open file description. The returned table stays unbound
//! until its caller publishes it with a new record-lock identity.

macro_rules! copy_schema {
    ($limit:ident, $data:ident) => {
        $limit!(MAX_FDS, 64, 256);
        $limit!(MAX_OFD, 256, 1024);

        $data! {
            #[derive(Clone, Copy)]
            struct Descriptor {
                ofd: usize,
                cloexec: bool,
            }

            pub struct Fds {
                entries: [Option<Descriptor>; MAX_FDS],
                // Files sharing a table share classic POSIX locks. The PID printed by
                // F_GETLK belongs to the operation that established a range.
                record_owner: Option<(usize, u64)>,
            }
        }
    };
}

macro_rules! copy_table_source {
    ($step:ident, $scan:ident, $facts:ident) => {
        $step! {
            fn count_entries(
                fds: &Fds, counts: &mut [u32; MAX_OFD],
            ) -> (ok: bool)
            [
                requires tally(fds, old(counts)@, 0),
                ensures
                    ok == valid_indices(fds, MAX_FDS as nat),
                    ok ==> tally(fds, final(counts)@, MAX_FDS as nat),
            ]
            {
                let mut cursor: usize = 0;
                $scan! {
                    while (cursor < MAX_FDS)
                    [
                        invariant
                            cursor <= MAX_FDS,
                            valid_indices(fds, cursor as nat),
                            tally(fds, counts@, cursor as nat),
                        decreases MAX_FDS - cursor,
                    ]
                    {
                        $facts!(snapshot prior, counts);
                        if let Some(d) = fds.entries[cursor] {
                            if d.ofd >= MAX_OFD {
                                $facts! { assert(!valid_indices(fds, MAX_FDS as nat)); }
                                return false;
                            }
                            counts[d.ofd] += 1;
                        }
                        $facts! { advance_counts(fds, prior@, counts@, cursor as nat); }
                        cursor += 1;
                    }
                }
                true
            }
        }

        $step! {
            fn copy_table(
                fds: &Fds, ofds: &mut [Option<Ofd>; MAX_OFD],
            ) -> (out: core::result::Result<Fds, i32>)
            [
                ensures
                    out.is_ok() == admissible(fds, old(ofds)@),
                    out.is_ok() ==> {
                        &&& out.unwrap().entries == fds.entries
                        &&& out.unwrap().record_owner.is_none()
                        &&& retained(old(ofds)@, final(ofds)@, fds)
                    },
                    out.is_err() ==> {
                        &&& *final(ofds) == *old(ofds)
                        &&& match out {
                            Err(code) => failure(fds, old(ofds)@, code),
                            Ok(_) => false,
                        }
                    },
            ]
            {
                let mut counts = [0u32; MAX_OFD];
                if !count_entries(fds, &mut counts) {
                    return Err(EBADF);
                }
                let mut checked: usize = 0;
                $scan! {
                    while (checked < MAX_OFD)
                    [
                        invariant
                            checked <= MAX_OFD,
                            *ofds == *old(ofds),
                            valid_indices(fds, MAX_FDS as nat),
                            tally(fds, counts@, MAX_FDS as nat),
                            ready(ofds@, fds, checked as nat),
                        decreases MAX_OFD - checked,
                    ]
                    {
                        let extra = counts[checked];
                        if extra != 0 {
                            let Some(current) = &ofds[checked] else {
                                $facts! { reject(fds, ofds@, checked as int, EBADF); }
                                return Err(EBADF);
                            };
                            if current.refs == 0 {
                                $facts! { reject(fds, ofds@, checked as int, EBADF); }
                                return Err(EBADF);
                            }
                            if current.refs > u32::MAX - extra {
                                $facts! { reject(fds, ofds@, checked as int, ENFILE); }
                                return Err(ENFILE);
                            }
                        }
                        $facts! { assert(fits(ofds@[checked as int], total(fds, checked as int))); }
                        checked += 1;
                    }
                }
                let mut i: usize = 0;
                $scan! {
                    while (i < MAX_OFD)
                    [
                        invariant
                            i <= MAX_OFD,
                            admissible(fds, old(ofds)@),
                            tally(fds, counts@, MAX_FDS as nat),
                            copied_through(old(ofds)@, ofds@, fds, i as nat),
                        decreases MAX_OFD - i,
                    ]
                    {
                        let extra = counts[i];
                        $facts! { assert(fits(old(ofds)@[i as int], total(fds, i as int))); }
                        if extra != 0 {
                            ofds[i].as_mut().unwrap().refs += extra;
                        }
                        i += 1;
                    }
                }
                Ok(Fds {
                    entries: fds.entries,
                    record_owner: None,
                })
            }
        }

        // A failed prepare cannot release a last reference. The original
        // table is still live and unchanged. Check this before subtracting.
        $step! {
            fn cancel_table(
                copy: &Fds, ofds: &mut [Option<Ofd>; MAX_OFD],
            ) -> (ok: bool)
            [
                ensures
                    ok == cancellable(copy, old(ofds)@),
                    ok ==> {
                        &&& retained(final(ofds)@, old(ofds)@, copy)
                        &&& admissible(copy, final(ofds)@)
                    },
                    !ok ==> *final(ofds) == *old(ofds),
            ]
            {
                if copy.record_owner.is_some() {
                    return false;
                }
                let mut counts = [0u32; MAX_OFD];
                if !count_entries(copy, &mut counts) {
                    return false;
                }
                let mut validated: usize = 0;
                $scan! {
                    while (validated < MAX_OFD)
                    [
                        invariant
                            validated <= MAX_OFD,
                            *ofds == *old(ofds),
                            copy.record_owner.is_none(),
                            valid_indices(copy, MAX_FDS as nat),
                            tally(copy, counts@, MAX_FDS as nat),
                            spare(ofds@, copy, validated as nat),
                        decreases MAX_OFD - validated,
                    ]
                    {
                        let extra = counts[validated];
                        if extra != 0 {
                            let Some(current) = &ofds[validated] else {
                                $facts! { assert(!has_source(ofds@[validated as int], total(copy, validated as int))); }
                                return false;
                            };
                            if current.refs <= extra {
                                $facts! { assert(!has_source(ofds@[validated as int], total(copy, validated as int))); }
                                return false;
                            }
                        }
                        $facts! { assert(has_source(ofds@[validated as int], total(copy, validated as int))); }
                        validated += 1;
                    }
                }
                let mut released: usize = 0;
                $scan! {
                    while (released < MAX_OFD)
                    [
                        invariant
                            released <= MAX_OFD,
                            cancellable(copy, old(ofds)@),
                            tally(copy, counts@, MAX_FDS as nat),
                            copied_through(ofds@, old(ofds)@, copy, released as nat),
                            ready(ofds@, copy, released as nat),
                        decreases MAX_OFD - released,
                    ]
                    {
                        let extra = counts[released];
                        $facts! { assert(has_source(old(ofds)@[released as int], total(copy, released as int))); }
                        if extra != 0 {
                            ofds[released].as_mut().unwrap().refs -= extra;
                        }
                        released += 1;
                    }
                }
                true
            }
        }
    };
}
