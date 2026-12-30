//! Pure placement for one synchronous JBD2 transaction in a bounded log.

macro_rules! journal_plan_source {
    ($item:ident, $facts:ident) => {
        $item! { const BLOCK_BYTES: usize = 4096; }
        $item! { const RECORD_HEADER: usize = 12; }
        $item! { const TAG_BYTES: usize = 16; }
        $item! { const UUID_BYTES: usize = 16; }
        $item! { const TRAILER_BYTES: usize = 4; }
        $item! { const MIN_LOG_BLOCKS: u32 = 1024; }
        $item! { const MAX_LOG_BLOCKS: u32 = 32768; }
        $item! {
            pub(super) const TAGS: usize =
                (BLOCK_BYTES - RECORD_HEADER - UUID_BYTES - TRAILER_BYTES) / TAG_BYTES;
        }

        $item! {
            #[derive(Clone, Copy)]
            pub(super) struct Layout {
                tags: u32,
                descriptors: u32,
                commit: u32,
                terminator: u32,
            }
        }

        $item! {
            impl Layout {
                pub(super) fn commit(self) -> u32 { self.commit }
                pub(super) fn terminator(self) -> u32 { self.terminator }
            }
        }

        $item! {
            #[derive(Clone, Copy)]
            pub(super) struct Batch {
                descriptor: u32,
                tags: u32,
            }
        }

        $item! {
            impl Batch {
                pub(super) fn descriptor(self) -> u32 { self.descriptor }
            }
        }

        $item! {
            pub(super) struct Tag {
                pub(super) block: u32,
                pub(super) offset: usize,
                pub(super) last: bool,
            }
        }

        $item! {
            #[allow(
                clippy::manual_range_contains,
                clippy::manual_div_ceil,
                reason = "The linked verifier reasons about primitive comparisons and division"
            )]
            pub(super) fn layout(log_blocks: u32, count: usize) -> (result: Option<Layout>)
            [ensures layout_result(log_blocks, count, result),]
            {
                if log_blocks < MIN_LOG_BLOCKS || log_blocks > MAX_LOG_BLOCKS
                    || count > MAX_LOG_BLOCKS as usize
                {
                    return None;
                }
                let tags = count as u32;
                let per_batch = TAGS as u32;
                let descriptors = (tags + per_batch - 1) / per_batch;
                let footprint = tags + descriptors + 3;
                if footprint > log_blocks {
                    return None;
                }
                Some(Layout {
                    tags,
                    descriptors,
                    commit: footprint - 2,
                    terminator: footprint - 1,
                })
            }
        }

        $item! {
            pub(super) fn batch(layout: Layout, index: usize) -> (result: Option<Batch>)
            [requires valid_layout(layout), ensures batch_result(layout, index, result),]
            {
                if index >= layout.descriptors as usize {
                    return None;
                }
                let index = index as u32;
                let per_batch = TAGS as u32;
                $facts! {
                    assert(index < layout.descriptors);
                    assert(index < 130);
                    assert(per_batch == 254);
                    assert(index as int * 254 < layout.tags as int);
                }
                let first = index * per_batch;
                let remaining = layout.tags - first;
                let tags = if remaining < per_batch { remaining } else { per_batch };
                Some(Batch { descriptor: 1 + index + first, tags })
            }
        }

        $item! {
            pub(super) fn tag(batch: Batch, index: usize) -> (result: Option<Tag>)
            [requires valid_batch(batch), ensures tag_result(batch, index, result),]
            {
                if index >= batch.tags as usize {
                    return None;
                }
                let uuid = if index == 0 { 0 } else { UUID_BYTES };
                Some(Tag {
                    block: batch.descriptor + 1 + index as u32,
                    offset: RECORD_HEADER + index * TAG_BYTES + uuid,
                    last: index + 1 == batch.tags as usize,
                })
            }
        }
    };
}

macro_rules! plain_item {
    ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        $(#[$attr])*
        $vis fn $name($($args)*) -> $ret $body
    };
    ($($item:tt)*) => { $($item)* };
}

macro_rules! no_facts {
    ($($facts:tt)*) => {};
}

journal_plan_source!(plain_item, no_facts);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_counts_the_superblock_every_descriptor_and_both_trailers() {
        assert!(layout(1023, 0).is_none());
        assert!(layout(32769, 1).is_none());
        assert!(layout(32768, usize::MAX).is_none());
        let empty = layout(1024, 0).unwrap();
        assert_eq!((empty.commit(), empty.terminator()), (1, 2));
        assert!(batch(empty, 0).is_none());

        let four_full_batches = layout(1024, 1016).unwrap();
        assert_eq!(
            (four_full_batches.commit(), four_full_batches.terminator()),
            (1021, 1022)
        );
        assert!(layout(1024, 1017).is_none());
        let exact = layout(1025, 1017).unwrap();
        assert_eq!((exact.commit(), exact.terminator()), (1023, 1024));
        let largest = layout(32768, 32636).unwrap();
        assert_eq!((largest.commit(), largest.terminator()), (32766, 32767));
        assert!(layout(32768, 32637).is_none());
    }

    #[test]
    fn first_uuid_and_descriptor_checksum_do_not_overlap_tags() {
        assert_eq!(TAGS, 254);
        let layout = layout(1024, TAGS + 1).unwrap();
        let first = batch(layout, 0).unwrap();
        assert_eq!(first.descriptor(), 1);
        let header_tag = tag(first, 0).unwrap();
        assert_eq!(
            (header_tag.block, header_tag.offset, header_tag.last),
            (2, 12, false)
        );
        let second_tag = tag(first, 1).unwrap();
        assert_eq!((second_tag.block, second_tag.offset), (3, 44));
        let last_in_full_batch = tag(first, TAGS - 1).unwrap();
        assert_eq!(
            (last_in_full_batch.block, last_in_full_batch.offset),
            (255, 4076)
        );
        assert!(last_in_full_batch.last);
        assert!(tag(first, TAGS).is_none());

        let second = batch(layout, 1).unwrap();
        assert_eq!(second.descriptor(), 256);
        let only_tag = tag(second, 0).unwrap();
        assert_eq!(
            (only_tag.block, only_tag.offset, only_tag.last),
            (257, 12, true)
        );
        assert!(batch(layout, 2).is_none());
    }

    #[test]
    fn descriptor_payload_pairs_are_contiguous_to_the_commit() {
        for count in [1, 254, 255, 509, 1016, 1017, 32636] {
            let plan = layout(32768, count).unwrap();
            let mut cursor = 1;
            let mut remaining = count;
            for index in 0..count.div_ceil(TAGS) {
                let batch = batch(plan, index).unwrap();
                assert_eq!(batch.descriptor(), cursor);
                cursor += 1;
                let used = remaining.min(TAGS);
                for index in 0..used {
                    let tag = tag(batch, index).unwrap();
                    assert_eq!(tag.block, cursor);
                    assert_eq!(tag.last, index + 1 == used);
                    cursor += 1;
                }
                assert!(tag(batch, used).is_none());
                remaining -= used;
            }
            assert_eq!(remaining, 0);
            assert_eq!(cursor, plan.commit());
            assert_eq!(cursor + 1, plan.terminator());
        }
    }
}
