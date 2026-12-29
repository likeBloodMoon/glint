//! Reuse of decode buffers.
//!
//! A decoded picture is big (96 MB for 24 megapixels), and a fresh buffer of that size costs tens of
//! milliseconds in page faults before a single pixel is written: about a third of the time it takes to
//! decode the JPEG itself. Buffers of pictures that have left the viewer's cache are handed back through
//! [`recycle`] and go to the next decode, whose pages are then already mapped.

use std::sync::Mutex;

/// Smaller buffers are cheap to allocate afresh.
const MIN_BYTES: usize = 4 << 20;
const MAX_BUFFERS: usize = 3;
const MAX_TOTAL_BYTES: usize = 400 << 20;

static POOL: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

/// Give a pixel buffer that is no longer needed back for reuse. Any `Vec<u8>` is accepted; small ones are
/// simply dropped. At most a few buffers are kept, so this never holds more than a bounded amount of memory.
pub fn recycle(mut buffer: Vec<u8>) {
    if buffer.capacity() < MIN_BYTES || buffer.capacity() > MAX_TOTAL_BYTES {
        return;
    }
    buffer.clear();
    let Ok(mut pool) = POOL.lock() else { return };
    pool.push(buffer);
    // Oldest first out.
    while pool.len() > MAX_BUFFERS || pool.iter().map(Vec::capacity).sum::<usize>() > MAX_TOTAL_BYTES {
        pool.remove(0);
    }
}

/// A zero-filled buffer of `len` bytes made from a recycled one, if one of a fitting size is waiting.
pub(crate) fn take_zeroed(len: usize) -> Option<Vec<u8>> {
    if len < MIN_BYTES {
        return None;
    }
    let mut buffer = {
        let mut pool = POOL.lock().ok()?;
        // The tightest fit, and never a buffer more than twice as big as needed.
        let fits = |b: &Vec<u8>| b.capacity() >= len && b.capacity() / 2 <= len;
        let best = pool.iter().enumerate().filter(|(_, b)| fits(b)).min_by_key(|(_, b)| b.capacity())?.0;
        pool.swap_remove(best)
    };
    // Clearing pages that are already mapped costs a third of faulting in new ones.
    buffer.resize(len, 0);
    Some(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recycled_buffer_comes_back_zeroed_and_only_for_fitting_sizes() {
        // Sizes no other test asks for, so parallel tests cannot take this buffer.
        let len = MIN_BYTES + 12_345;
        let mut buffer = vec![7u8; len];
        buffer[0] = 9;
        let address = buffer.as_ptr();
        recycle(buffer);
        assert!(take_zeroed(len * 3).is_none(), "too small for this request");
        assert!(take_zeroed(len / 2 - 1).is_none(), "more than twice as big as needed");
        let again = take_zeroed(len - 100).expect("fits");
        assert_eq!(again.as_ptr(), address, "the same allocation");
        assert_eq!(again.len(), len - 100);
        assert!(again.iter().all(|b| *b == 0));
        assert!(take_zeroed(len - 100).is_none(), "taken");
        recycle(vec![1u8; 1000]);
        assert!(take_zeroed(1000).is_none(), "small buffers are not pooled");
    }
}
