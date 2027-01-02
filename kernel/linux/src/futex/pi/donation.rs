//! Propagate the lowest numerical nice value from each donor to its owner.
//! The verifier expands the same scan with ghost annotations.
use crate::TASKS;

macro_rules! donation_source {
    ($function:ident, $scan:ident, $facts:ident) => {
        $function! {
            pub(super) fn propagate(base: [i8; TASKS], edges: [Option<usize>; TASKS]) -> (out: [i8; TASKS])
            [
                ensures
                    explained(base@, edges@, out@),
                    below(base@, out@),
                    stable(edges@, out@, TASKS as int),
                    minimum_on_paths(base@, edges@, out@),
            ]
            {
                let mut values = base;
                let mut changed = true;
                $facts! { initial(base@, edges@); }
                $scan! {
                    while (changed)
                    [
                        invariant
                            explained(base@, edges@, values@),
                            below(base@, values@),
                            !changed ==> stable(edges@, values@, TASKS as int),
                        decreases potential(values@), if changed { 1int } else { 0int },
                    ]
                    {
                        $facts! { snapshot before, values }
                        changed = false;
                        let mut i = 0usize;
                        $scan! {
                            while (i < TASKS)
                            [
                                invariant
                                    i <= TASKS,
                                    explained(base@, edges@, values@),
                                    below(base@, values@),
                                    !changed ==> stable(edges@, values@, i as int),
                                    !changed ==> values@ == before@,
                                    changed ==> potential(values@) < potential(before@),
                                decreases TASKS - i,
                            ]
                            {
                                if let Some(j) = edges[i] {
                                    if j < TASKS && values[i] < values[j] {
                                        let donated = values[i];
                                        $facts! { relaxation(base@, edges@, values@, i as int, j as int); }
                                        values[j] = donated;
                                        changed = true;
                                    }
                                }
                                i += 1;
                            }
                        }
                        $facts! { nonnegative(values@); }
                    }
                }
                $facts! { all_donors(base@, edges@, values@); }
                values
            }
        }
    };
}

macro_rules! function {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => { $vis fn $name($($args)*) -> $ret $body };
}
macro_rules! scan {
    (while ($condition:expr) [$($invariants:tt)*] $body:block) => { while $condition $body };
}
macro_rules! facts {
    ($($body:tt)*) => {};
}
donation_source!(function, scan, facts);
