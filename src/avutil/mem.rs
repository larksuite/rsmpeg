use std::ptr::NonNull;

use crate::{ffi, shared::PointerUpgrade};

wrap! {
    AVMem: u8,
    len: usize = 0
}

impl AVMem {
    pub fn new(len: usize) -> Self {
        // Allocate and zero at least one byte because FFmpeg's `av_mallocz(0)`
        // passes 0 to `memset` on a 1-byte allocation, and `Deref<Target = u8>`
        // reads the first byte safely.
        let data = unsafe { ffi::av_mallocz(len.max(1) as _) as *mut u8 }
            .upgrade()
            .unwrap();
        unsafe { Self::from_raw_parts(data, len) }
    }

    /// Construct an [`AVMem`] from a raw FFmpeg allocation pointer and byte length.
    ///
    /// # Safety
    /// `raw` must point to memory allocated by FFmpeg's allocator (freeable with
    /// `av_free`), valid for `len` bytes, with the first byte initialized for
    /// `Deref<Target = u8>`.
    pub unsafe fn from_raw_parts(raw: NonNull<u8>, len: usize) -> Self {
        let mut mem = unsafe { Self::from_raw(raw) };
        mem.len = len;
        mem
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Drop for AVMem {
    fn drop(&mut self) {
        unsafe { ffi::av_free(self.as_mut_ptr() as _) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_av_mem_len_and_zeroed() {
        let mem = AVMem::new(64);
        assert_eq!(mem.len(), 64);
        assert!(!mem.is_empty());
        let bytes = unsafe { std::slice::from_raw_parts(mem.as_ptr(), mem.len()) };
        assert!(bytes.iter().all(|&b| b == 0));

        let empty = AVMem::new(0);
        assert_eq!(empty.len(), 0);
        assert!(empty.is_empty());
        assert_eq!(*empty, 0);

        let raw = mem.into_raw();
        let rebuilt = unsafe { AVMem::from_raw_parts(raw, 64) };
        assert_eq!(rebuilt.len(), 64);
    }
}
