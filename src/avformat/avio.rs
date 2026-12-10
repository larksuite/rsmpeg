use std::{
    ffi::{c_void, CStr},
    ops::Deref,
    ptr::{self, NonNull},
    slice,
};

use crate::{
    avutil::{AVDictionary, AVMem},
    error::*,
    ffi,
    shared::*,
};

wrap!(AVIOContext: ffi::AVIOContext);

pub struct AVIOContextURL(AVIOContext);

impl Deref for AVIOContextURL {
    type Target = AVIOContext;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for AVIOContextURL {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl AVIOContextURL {
    /// Create and initialize a [`AVIOContextURL`] for accessing the resource indicated
    /// by url.
    ///
    /// When the resource indicated by url has been opened in read+write mode,
    /// the [`AVIOContextURL`] can be used only for writing.
    ///
    /// `options` A dictionary filled with protocol-private options.
    pub fn open(
        url: &CStr,
        flags: u32,
        options: Option<&mut Option<AVDictionary>>,
    ) -> Result<Self> {
        let mut io_context = ptr::null_mut();
        let mut dummy_options = None;
        let options = options.unwrap_or(&mut dummy_options);
        let mut options_ptr = options
            .as_mut()
            .map(|x| x.as_mut_ptr())
            .unwrap_or_else(ptr::null_mut);

        unsafe {
            ffi::avio_open2(
                &mut io_context,
                url.as_ptr(),
                flags as _,
                ptr::null(),
                &mut options_ptr,
            )
        }
        .upgrade()?;

        // Forget the old options since it's ownership is transferred.
        let mut new_options = options_ptr
            .upgrade()
            .map(|x| unsafe { AVDictionary::from_raw(x) });
        std::mem::swap(options, &mut new_options);
        std::mem::forget(new_options);

        Ok(Self(unsafe {
            AVIOContext::from_raw(NonNull::new(io_context).unwrap())
        }))
    }
}

impl Drop for AVIOContextURL {
    fn drop(&mut self) {
        unsafe { ffi::avio_close(self.as_mut_ptr()) }
            .upgrade()
            .unwrap();
    }
}

/// Custom [`AVIOContext`], used for custom IO.
pub struct AVIOContextCustom {
    inner: AVIOContext,
    _opaque: Box<Opaque>,
}

impl Deref for AVIOContextCustom {
    type Target = AVIOContext;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl std::ops::DerefMut for AVIOContextCustom {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

pub type ReadPacketCallback = Box<dyn FnMut(&mut Vec<u8>, &mut [u8]) -> i32 + Send + 'static>;
pub type WritePacketCallback = Box<dyn FnMut(&mut Vec<u8>, &[u8]) -> i32 + Send + 'static>;
pub type SeekCallback = Box<dyn FnMut(&mut Vec<u8>, i64, i32) -> i64 + Send + 'static>;

pub struct Opaque {
    data: Vec<u8>,
    read_buf: Vec<u8>,
    read_packet: Option<ReadPacketCallback>,
    write_packet: Option<WritePacketCallback>,
    seek: Option<SeekCallback>,
}

impl AVIOContextCustom {
    /// `write_flag` - set to `false` on read, set to `true` on write.
    pub fn alloc_context(
        mut buffer: AVMem,
        write_flag: bool,
        data: Vec<u8>,
        read_packet: Option<ReadPacketCallback>,
        write_packet: Option<WritePacketCallback>,
        seek: Option<SeekCallback>,
    ) -> Self {
        // According to the documentation of `avio_alloc_context`:
        //
        // `buffer`: Memory block for input/output operations via AVIOContext. The
        // buffer must be allocated with av_malloc() and friends. It may be freed
        // and replaced with a new buffer by libavformat.
        //
        // So this function accepts `AVMem` rather than ordinary `*mut u8`.

        let (read_packet_c, write_packet_c, seek_c) = {
            use std::os::raw::c_void;
            // Function is called when the function is given and opaque is not null.
            unsafe extern "C" fn read_c(opaque: *mut c_void, data: *mut u8, len: i32) -> i32 {
                let Ok(buf_len) = usize::try_from(len) else {
                    return ffi::AVERROR(ffi::EINVAL);
                };
                if buf_len > 0 && data.is_null() {
                    return ffi::AVERROR(ffi::EINVAL);
                }
                let opaque = unsafe { (opaque as *mut Opaque).as_mut() }.unwrap();
                if opaque.read_buf.len() < buf_len {
                    opaque.read_buf.resize(buf_len, 0);
                }
                // Stage reads in an initialized buffer and copy back only the
                // reported length so FFmpeg's buffer is never read uninitialized,
                // short reads do not repeatedly zero the tail, and cached bytes
                // stay intact on EOF or error for backward seeks.
                let buf = &mut opaque.read_buf[..buf_len];
                // `len >= 0`, so `min(len)` preserves all negative error codes.
                let read = opaque.read_packet.as_mut().unwrap()(&mut opaque.data, buf).min(len);
                if read > 0 {
                    unsafe {
                        ptr::copy_nonoverlapping(opaque.read_buf.as_ptr(), data, read as usize);
                    }
                }
                read
            }
            #[cfg(not(feature = "ffmpeg7"))]
            unsafe extern "C" fn write_c(opaque: *mut c_void, data: *mut u8, len: i32) -> i32 {
                let buf = unsafe { slice::from_raw_parts(data, len as usize) };
                let opaque = unsafe { (opaque as *mut Opaque).as_mut() }.unwrap();
                opaque.write_packet.as_mut().unwrap()(&mut opaque.data, buf)
            }
            #[cfg(feature = "ffmpeg7")]
            unsafe extern "C" fn write_c(opaque: *mut c_void, data: *const u8, len: i32) -> i32 {
                let buf = unsafe { slice::from_raw_parts(data, len as usize) };
                let opaque = unsafe { (opaque as *mut Opaque).as_mut() }.unwrap();
                opaque.write_packet.as_mut().unwrap()(&mut opaque.data, buf)
            }
            unsafe extern "C" fn seek_c(opaque: *mut c_void, offset: i64, whence: i32) -> i64 {
                let opaque = unsafe { (opaque as *mut Opaque).as_mut() }.unwrap();
                opaque.seek.as_mut().unwrap()(&mut opaque.data, offset, whence)
            }

            (
                read_packet.is_some().then_some(read_c as _),
                // Note: If compiler errors here, you might have used wrong feature flag(ffmpeg6|ffmpeg7).
                write_packet.is_some().then_some(write_c as _),
                seek.is_some().then_some(seek_c as _),
            )
        };

        let mut opaque = Box::new(Opaque {
            data,
            read_buf: Vec::new(),
            read_packet,
            write_packet,
            seek,
        });

        let buffer_size =
            i32::try_from(buffer.len()).expect("AVIOContextCustom buffer length exceeds i32::MAX");

        // After reading the implementation, avio_alloc_context only fails on no
        // memory.
        let context = unsafe {
            ffi::avio_alloc_context(
                buffer.as_mut_ptr(),
                buffer_size,
                if write_flag { 1 } else { 0 },
                &mut *opaque as *mut _ as _,
                read_packet_c,
                write_packet_c,
                seek_c,
            )
        }
        .upgrade()
        .unwrap();

        // If `AVIOContext` allocation successes, buffer is transferred to
        // `AVIOContext::buffer`, so we don't call drop function of `AVMem`, later
        // it will be freed in `AVIOContext::drop`.
        let _ = buffer.into_raw();

        Self {
            inner: unsafe { AVIOContext::from_raw(context) },
            _opaque: opaque,
        }
    }

    /// Re-take the ownership of the `data` passed in `alloc_context`.
    /// The `data` inside this will be set to an empty vector.
    pub fn take_data(&mut self) -> Vec<u8> {
        std::mem::take(&mut self._opaque.data)
    }

    /// Get a mutable reference to the data inside this context.
    pub fn as_mut_data(&mut self) -> &mut Vec<u8> {
        &mut self._opaque.data
    }
}

impl Drop for AVIOContextCustom {
    fn drop(&mut self) {
        // Recover the `AVMem` fom the buffer and drop it. We don't attach the
        // AVMem to this type because according to the documentation, the buffer
        // pointer may be changed during it's usage.
        //
        // There is no need to change self.buffer to null because
        // avio_context_free is just `av_freep`.
        if let Some(buffer) = NonNull::new(self.buffer) {
            let _ = unsafe { AVMem::from_raw(buffer) };
        }
        unsafe { ffi::avio_context_free(&mut self.as_mut_ptr()) };
    }
}

pub struct AVIOProtocol;

impl AVIOProtocol {
    /// Return the name of the protocol that will handle the passed URL.
    pub fn find_protocol_name(url: &CStr) -> Option<&'static CStr> {
        unsafe {
            ffi::avio_find_protocol_name(url.as_ptr())
                .upgrade()
                .map(|x| CStr::from_ptr(x.as_ptr()))
        }
    }

    /// Iterate through names of available output protocols.
    pub fn outputs() -> AVIOProtocolIter {
        AVIOProtocolIter {
            opaque: ptr::null_mut(),
            output: 1,
        }
    }

    /// Iterate through names of available input protocols.
    pub fn inputs() -> AVIOProtocolIter {
        AVIOProtocolIter {
            opaque: ptr::null_mut(),
            output: 0,
        }
    }
}

pub struct AVIOProtocolIter {
    opaque: *mut c_void,
    output: i32,
}

impl Iterator for AVIOProtocolIter {
    type Item = &'static CStr;

    fn next(&mut self) -> Option<Self::Item> {
        unsafe {
            ffi::avio_enum_protocols(&mut self.opaque, self.output)
                .upgrade()
                .map(|x| CStr::from_ptr(x.as_ptr()))
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_iterate_output_protocols() {
        let outputs = AVIOProtocol::outputs()
            .map(|x| x.to_str().unwrap())
            .collect::<Vec<_>>();
        dbg!(&outputs);
        assert!(!outputs.is_empty());
        assert!(outputs.contains(&"file"));
        assert!(outputs.contains(&"http"));
        assert!(outputs.contains(&"rtmp"));
    }

    #[test]
    fn test_iterate_input_protocols() {
        let inputs = AVIOProtocol::inputs()
            .map(|x| x.to_str().unwrap())
            .collect::<Vec<_>>();
        dbg!(&inputs);
        assert!(!inputs.is_empty());
        assert!(inputs.contains(&"file"));
        assert!(inputs.contains(&"http"));
        assert!(inputs.contains(&"async"));
    }

    #[test]
    fn test_custom_read_zeroes_buffer_before_callback() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };

        let saw_all_zero = Arc::new(AtomicBool::new(false));
        let saw_flag = Arc::clone(&saw_all_zero);
        let mut mem = AVMem::new(64);
        unsafe { ptr::write_bytes(mem.as_mut_ptr(), 0xAA, 64) };
        let mut ctx = AVIOContextCustom::alloc_context(
            mem,
            false,
            Vec::new(),
            Some(Box::new(move |_, buf| {
                saw_flag.store(buf.iter().all(|&b| b == 0), Ordering::SeqCst);
                ffi::AVERROR_EOF
            })),
            None,
            None,
        );
        let mut dst = [0u8; 32];
        let ret = unsafe { ffi::avio_read(ctx.as_mut_ptr(), dst.as_mut_ptr(), dst.len() as i32) };
        assert_eq!(ret, ffi::AVERROR_EOF);
        assert!(
            saw_all_zero.load(Ordering::SeqCst),
            "read callback received non-zero bytes"
        );
    }

    #[test]
    fn test_custom_read_clamps_return_and_preserves_errors() {
        let ctx = AVIOContextCustom::alloc_context(
            AVMem::new(64),
            false,
            Vec::new(),
            Some(Box::new(|_, buf| {
                buf.fill(0x55);
                i32::MAX
            })),
            None,
            None,
        );
        let read_fn = ctx.read_packet.unwrap();
        let mut buf = [0xAAu8; 32];
        let ret = unsafe { read_fn(ctx.opaque, buf.as_mut_ptr(), buf.len() as i32) };
        assert_eq!(ret, 32);

        assert_eq!(
            unsafe { read_fn(ctx.opaque, buf.as_mut_ptr(), -1) },
            ffi::AVERROR(ffi::EINVAL)
        );
        assert_eq!(
            unsafe { read_fn(ctx.opaque, ptr::null_mut(), 8) },
            ffi::AVERROR(ffi::EINVAL)
        );
        assert_eq!(unsafe { read_fn(ctx.opaque, ptr::null_mut(), 0) }, 0);

        let err_ctx = AVIOContextCustom::alloc_context(
            AVMem::new(64),
            false,
            Vec::new(),
            Some(Box::new(|_, _| ffi::AVERROR_EOF)),
            None,
            None,
        );
        let err_read_fn = err_ctx.read_packet.unwrap();
        buf.fill(0xCC);
        assert_eq!(
            unsafe { err_read_fn(err_ctx.opaque, buf.as_mut_ptr(), buf.len() as i32) },
            ffi::AVERROR_EOF
        );
        assert!(buf.iter().all(|&b| b == 0xCC));
    }

    #[test]
    fn test_custom_read_preserves_seekback_cache_at_eof() {
        let payload = [0x3Cu8; 64];
        let mut sent = false;
        let mut ctx = AVIOContextCustom::alloc_context(
            AVMem::new(64),
            false,
            Vec::new(),
            Some(Box::new(move |_, buf| {
                if sent {
                    ffi::AVERROR_EOF
                } else {
                    sent = true;
                    buf[..payload.len()].copy_from_slice(&payload);
                    payload.len() as i32
                }
            })),
            None,
            None,
        );
        let mut first = [0u8; 64];
        assert_eq!(
            unsafe { ffi::avio_read(ctx.as_mut_ptr(), first.as_mut_ptr(), 64) },
            64
        );
        assert_eq!(first, payload);
        let mut extra = [0u8; 1];
        assert_eq!(
            unsafe { ffi::avio_read(ctx.as_mut_ptr(), extra.as_mut_ptr(), 1) },
            ffi::AVERROR_EOF
        );
        assert_eq!(
            unsafe { ffi::avio_seek(ctx.as_mut_ptr(), 0, ffi::SEEK_SET as i32) },
            0
        );
        let mut reread = [0u8; 64];
        assert_eq!(
            unsafe { ffi::avio_read(ctx.as_mut_ptr(), reread.as_mut_ptr(), 64) },
            64
        );
        assert_eq!(reread, payload);
    }
}
