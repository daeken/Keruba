//! Intrusive AVL index. Slots own their links, so publication and removal
//! touch only existing storage after the caller reserves a new slot.
use core::{cmp::Ordering, num::NonZeroUsize};

pub(super) type Link = Option<NonZeroUsize>;

pub(super) fn link(slot: usize) -> Link {
    // Every slot belongs to a Vec of nonzero-sized elements.
    NonZeroUsize::new(slot + 1)
}

pub(super) fn slot(link: Link) -> Option<usize> {
    link.map(|value| value.get() - 1)
}

#[derive(Clone, Copy, Default)]
pub(super) struct Links {
    children: [Link; 2],
    height: u8,
}

pub(super) trait Arena {
    type Key: Copy;

    fn links(&self, index: usize, key: Self::Key) -> Links;
    fn set_links(&mut self, index: usize, key: Self::Key, links: Links);
    fn compare(&self, a: usize, b: usize, key: Self::Key) -> Ordering;
}

#[derive(Clone, Copy, Default)]
pub(super) struct Tree(Link);

impl Tree {
    pub(super) const EMPTY: Self = Self(None);

    pub(super) fn lower_bound<A: Arena>(
        self,
        arena: &A,
        key: A::Key,
        mut compare: impl FnMut(usize) -> Ordering,
    ) -> Option<usize> {
        let mut next = self.0;
        let mut found = None;
        while let Some(index) = slot(next) {
            let right = compare(index).is_lt();
            if !right {
                found = Some(index);
            }
            next = arena.links(index, key).children[usize::from(right)];
        }
        found
    }

    /// Seek once and advance in order without restarting at the root.
    pub(super) fn iter_from<'a, A: Arena>(
        self,
        arena: &'a A,
        key: A::Key,
        mut compare: impl FnMut(usize) -> Ordering,
    ) -> impl Iterator<Item = usize> + 'a
    where
        A::Key: 'a,
    {
        // Every two levels in the minimum AVL tree at least double the
        // node count. A usize gives a conservative bound on its height.
        let mut path = [0; 2 * usize::BITS as usize];
        let mut depth = 0;
        let mut next = self.0;
        while let Some(index) = slot(next) {
            let right = compare(index).is_lt();
            if !right {
                path[depth] = index;
                depth += 1;
            }
            next = arena.links(index, key).children[usize::from(right)];
        }
        core::iter::from_fn(move || {
            depth = depth.checked_sub(1)?;
            let current = path[depth];
            let mut next = arena.links(current, key).children[1];
            while let Some(index) = slot(next) {
                path[depth] = index;
                depth += 1;
                next = arena.links(index, key).children[0];
            }
            Some(current)
        })
    }

    pub(super) fn last<A: Arena>(self, arena: &A, key: A::Key) -> Option<usize> {
        let mut next = self.0;
        let mut found = None;
        while let Some(index) = slot(next) {
            found = Some(index);
            next = arena.links(index, key).children[1];
        }
        found
    }

    pub(super) fn insert<A: Arena>(&mut self, arena: &mut A, key: A::Key, index: usize) {
        self.0 = insert(arena, key, self.0, index);
    }

    pub(super) fn remove<A: Arena>(&mut self, arena: &mut A, key: A::Key, index: usize) {
        self.0 = remove(arena, key, self.0, index);
    }
}

fn height<A: Arena>(arena: &A, key: A::Key, child: Link) -> u8 {
    slot(child).map_or(0, |index| arena.links(index, key).height)
}

fn save<A: Arena>(arena: &mut A, key: A::Key, index: usize, children: [Link; 2]) {
    let height = 1 + height(arena, key, children[0]).max(height(arena, key, children[1]));
    arena.set_links(index, key, Links { children, height });
}

// Move the heavier child up, preserving the inorder traversal.
fn rotate<A: Arena>(arena: &mut A, key: A::Key, index: usize, heavy: usize) -> Link {
    let mut top = arena.links(index, key).children;
    let child = slot(top[heavy]).expect("child on the heavier side");
    let mut bottom = arena.links(child, key).children;
    top[heavy] = bottom[1 - heavy];
    bottom[1 - heavy] = link(index);
    save(arena, key, index, top);
    save(arena, key, child, bottom);
    link(child)
}

fn rebalance<A: Arena>(arena: &mut A, key: A::Key, index: usize, mut children: [Link; 2]) -> Link {
    let heights = children.map(|child| height(arena, key, child));
    let heavy = usize::from(heights[1] > heights[0]);
    let light = 1 - heavy;
    if heights[heavy] <= heights[light] + 1 {
        save(arena, key, index, children);
        return link(index);
    }
    let child = slot(children[heavy]).expect("child on the heavier side");
    let below = arena.links(child, key).children;
    if height(arena, key, below[light]) > height(arena, key, below[heavy]) {
        children[heavy] = rotate(arena, key, child, light);
    }
    save(arena, key, index, children);
    rotate(arena, key, index, heavy)
}

fn insert<A: Arena>(arena: &mut A, key: A::Key, root: Link, index: usize) -> Link {
    let Some(here) = slot(root) else {
        save(arena, key, index, [None; 2]);
        return link(index);
    };
    let order = arena.compare(here, index, key);
    debug_assert!(!order.is_eq());
    let branch = usize::from(order.is_lt());
    let mut children = arena.links(here, key).children;
    children[branch] = insert(arena, key, children[branch], index);
    rebalance(arena, key, here, children)
}

fn take_first<A: Arena>(arena: &mut A, key: A::Key, here: usize) -> (usize, Link) {
    let mut children = arena.links(here, key).children;
    let Some(left) = slot(children[0]) else {
        return (here, children[1]);
    };
    let (first, remaining) = take_first(arena, key, left);
    children[0] = remaining;
    (first, rebalance(arena, key, here, children))
}

fn remove<A: Arena>(arena: &mut A, key: A::Key, root: Link, index: usize) -> Link {
    let here = slot(root).expect("slot in index");
    let mut children = arena.links(here, key).children;
    if here != index {
        let branch = usize::from(arena.compare(here, index, key).is_lt());
        children[branch] = remove(arena, key, children[branch], index);
        return rebalance(arena, key, here, children);
    }
    match children {
        [None, right] => right,
        [left, None] => left,
        [left, right] => {
            let (first, after) = take_first(arena, key, slot(right).expect("right subtree"));
            rebalance(arena, key, first, [left, after])
        }
    }
}
