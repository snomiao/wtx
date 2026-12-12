//! Blocks of 1 MiB and more mapped on their own, and unmapped when freed:
//! the binary's allocator on macOS (rs/src/main.rs).
//!
//! What a closed connection held then goes back to the system at once, as
//! it does on Linux. musl maps every block over 128 KiB on its own; glibc
//! does too, with its threshold fixed (`give_back_large_blocks`); mimalloc
//! (bun's) purges what is freed. macOS's malloc keeps freed large blocks.
//! On macOS 15 they stay resident, marked reusable. On macOS 26 they stay
//! in the process's footprint: +425 MiB after 20 clients had been closed
//! with answers of 12 MB unread (rs/parity/limits.mjs, "unread answers").
//! Smaller blocks are the system malloc's.

use std::alloc::{GlobalAlloc, Layout, System};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The allocator: [`System`], but for blocks of [`THRESHOLD`] and more.
pub struct LargeBlocks;

/// The smallest block mapped on its own.
pub const THRESHOLD: usize = 1 << 20;

/// The size of a page (16 KiB on Apple silicon, 4 KiB on Intel).
fn page() -> usize {
    static PAGE: AtomicUsize = AtomicUsize::new(0);
    match PAGE.load(Ordering::Relaxed) {
        0 => {
            // SAFETY: sysconf only reads a value of the system.
            let size = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(4096).max(4096);
            PAGE.store(size, Ordering::Relaxed);
            size
        }
        size => size,
    }
}

/// The length mapped for a block of `layout`, if it is mapped on its own.
/// It depends on the layout only, as `dealloc` and `realloc` must decide
/// as `alloc` did.
fn mapped(layout: Layout) -> Option<usize> {
    let page = page();
    if layout.size() < THRESHOLD || layout.align() > page {
        return None;
    }
    layout.size().checked_add(page - 1).map(|size| size & !(page - 1))
}

/// A new mapping of `len` bytes, zeroed, or null.
fn map(len: usize) -> *mut u8 {
    // SAFETY: a new anonymous mapping overlaps nothing.
    let at = unsafe { libc::mmap(ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0) };
    if at == libc::MAP_FAILED {
        ptr::null_mut()
    } else {
        at.cast()
    }
}

// SAFETY: a block mapped on its own is `len` bytes at a page boundary,
// which meets every alignment up to a page's; it is unmapped only by
// `dealloc` (or `realloc`), with the same length, since that comes from the
// same layout. Every other block is the system's, given back to it.
unsafe impl GlobalAlloc for LargeBlocks {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        match mapped(layout) {
            Some(len) => map(len),
            None => System.alloc(layout),
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        match mapped(layout) {
            Some(len) => map(len),
            None => System.alloc_zeroed(layout),
        }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        match mapped(layout) {
            Some(len) => {
                libc::munmap(block.cast(), len);
            }
            None => System.dealloc(block, layout),
        }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_layout = Layout::from_size_align_unchecked(new_size, layout.align());
        match (mapped(layout), mapped(new_layout)) {
            (None, None) => System.realloc(block, layout, new_size),
            (Some(len), Some(new_len)) if len == new_len => block,
            _ => {
                let new_block = self.alloc(new_layout);
                if !new_block.is_null() {
                    ptr::copy_nonoverlapping(block, new_block, layout.size().min(new_size));
                    self.dealloc(block, layout);
                }
                new_block
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A block's bytes, written through `alloc` and kept through every
    /// `realloc` across the threshold, up and down.
    #[test]
    fn blocks_across_the_threshold() {
        let sizes = [64, THRESHOLD - 1, THRESHOLD, THRESHOLD + 1, 3 * THRESHOLD + 5, THRESHOLD, 100, 5 * THRESHOLD];
        // SAFETY: each block is used within its size and freed once, with
        // the layout it has.
        unsafe {
            let mut layout = Layout::from_size_align(sizes[0], 8).unwrap();
            let mut block = LargeBlocks.alloc(layout);
            assert!(!block.is_null());
            for (i, byte) in std::slice::from_raw_parts_mut(block, layout.size()).iter_mut().enumerate() {
                *byte = i as u8;
            }
            for &size in &sizes[1..] {
                let kept = layout.size().min(size);
                block = LargeBlocks.realloc(block, layout, size);
                assert!(!block.is_null());
                layout = Layout::from_size_align(size, 8).unwrap();
                let bytes = std::slice::from_raw_parts_mut(block, size);
                assert!(bytes[..kept].iter().enumerate().all(|(i, &byte)| byte == i as u8), "{size}");
                for (i, byte) in bytes.iter_mut().enumerate() {
                    *byte = i as u8;
                }
            }
            LargeBlocks.dealloc(block, layout);

            let zeroed = Layout::from_size_align(2 * THRESHOLD, 4096).unwrap();
            let block = LargeBlocks.alloc_zeroed(zeroed);
            assert!((block as usize).is_multiple_of(4096));
            assert!(std::slice::from_raw_parts(block, zeroed.size()).iter().all(|&byte| byte == 0));
            LargeBlocks.dealloc(block, zeroed);
        }
    }

    /// Mapped blocks go back to the system when freed.
    #[test]
    fn large_blocks_are_unmapped() {
        assert_eq!(mapped(Layout::from_size_align(THRESHOLD - 1, 1).unwrap()), None);
        assert_eq!(mapped(Layout::from_size_align(THRESHOLD, 1 << 20).unwrap()), None);
        let len = mapped(Layout::from_size_align(THRESHOLD + 1, 1).unwrap()).unwrap();
        assert!(len > THRESHOLD && len.is_multiple_of(page()) && len - THRESHOLD <= page());
    }
}
