//! The publication steps after submitting the log payload and zero markers.

macro_rules! publish_tail {
    ($io:ident) => {{
        $io.flush()?;
        $io.write_active_header()?;
        $io.write_commit_marker()?;
        $io.flush()?;
        $io.write_home_blocks()?;
        $io.flush()?;
        $io.write_empty_header()
    }};
}

pub(super) use publish_tail;
