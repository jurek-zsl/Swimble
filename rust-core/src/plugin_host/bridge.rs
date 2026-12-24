//! The internal C media bridge between Swift and the plugin host
//! (`include/swimble_bridge.h`). Not part of the plugin SDK.
//!
//! * Swift → Rust: [`swimble_bridge_install`] installs the video table;
//!   [`swimble_capture_deliver_video`], [`swimble_capture_deliver_audio`] and
//!   [`swimble_capture_end`] feed plugin capture streams (forwarded to
//!   `ext::services::capture`).
//! * Rust → Swift: [`video_bridge`] returns the installed
//!   [`SwimbleVideoBridgeV1`], which `ext::services::video` uses to present
//!   frames. Reading it is lock-free (`ArcSwapOption`), so frame-rate paths
//!   never contend.
//!
//! Every `extern "C"` entry point is wrapped in `catch_unwind`.

use super::ext::abi::{
    struct_size_of, swimble_status_t, SWIMBLE_INTERNAL, SWIMBLE_INVALID_ARG, SWIMBLE_OK,
};
use super::ext::services::capture;
use arc_swap::ArcSwapOption;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, OnceLock};

/// `SwimbleVideoBridgeV1`: the presentation table Swift implements.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleVideoBridgeV1 {
    pub struct_size: u32,
    pub ctx: *mut c_void,
    pub present_pixel_buffer:
        Option<unsafe extern "C" fn(ctx: *mut c_void, surface: u64, cvpb: *mut c_void, i64, u32)>,
    #[allow(clippy::type_complexity)]
    pub present_i420: Option<
        unsafe extern "C" fn(
            ctx: *mut c_void,
            surface: u64,
            y: *const u8,
            u: *const u8,
            v: *const u8,
            stride_y: i32,
            stride_u: i32,
            stride_v: i32,
            width: u32,
            height: u32,
            rotation: u32,
            pts_us: i64,
        ),
    >,
}

// SAFETY: the table is plain function pointers plus Swift's `ctx`, which the
// header requires to be usable from any thread.
unsafe impl Send for SwimbleVideoBridgeV1 {}
unsafe impl Sync for SwimbleVideoBridgeV1 {}

fn slot() -> &'static ArcSwapOption<SwimbleVideoBridgeV1> {
    static SLOT: OnceLock<ArcSwapOption<SwimbleVideoBridgeV1>> = OnceLock::new();
    SLOT.get_or_init(ArcSwapOption::empty)
}

/// The installed video table, if Swift installed one. Lock-free.
pub fn video_bridge() -> Option<Arc<SwimbleVideoBridgeV1>> {
    slot().load_full()
}

fn guarded(f: impl FnOnce() -> swimble_status_t) -> swimble_status_t {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(SWIMBLE_INTERNAL)
}

/// Install (copy) the video table; NULL removes it. Fields beyond the
/// table's `struct_size` are treated as absent.
///
/// # Safety
/// `table` must be NULL or point to a readable `SwimbleVideoBridgeV1` of at
/// least `struct_size` bytes.
#[no_mangle]
pub unsafe extern "C" fn swimble_bridge_install(
    table: *const SwimbleVideoBridgeV1,
) -> swimble_status_t {
    guarded(|| {
        if table.is_null() {
            slot().store(None);
            return SWIMBLE_OK;
        }
        let size = (*table).struct_size as usize;
        let ptr = std::mem::size_of::<usize>();
        if size < std::mem::offset_of!(SwimbleVideoBridgeV1, ctx) + ptr {
            return SWIMBLE_INVALID_ARG;
        }
        let mut copy = SwimbleVideoBridgeV1 {
            struct_size: struct_size_of::<SwimbleVideoBridgeV1>(),
            ctx: (*table).ctx,
            present_pixel_buffer: None,
            present_i420: None,
        };
        if size >= std::mem::offset_of!(SwimbleVideoBridgeV1, present_pixel_buffer) + ptr {
            copy.present_pixel_buffer = (*table).present_pixel_buffer;
        }
        if size >= std::mem::offset_of!(SwimbleVideoBridgeV1, present_i420) + ptr {
            copy.present_i420 = (*table).present_i420;
        }
        slot().store(Some(Arc::new(copy)));
        SWIMBLE_OK
    })
}

/// Copy an I420 frame into NV12 planes of the same size (Swift's I420
/// presentation path fills pooled CVPixelBuffers with this).
///
/// # Safety
/// Each source plane must cover `rows * stride` readable bytes (the last
/// row only `width` of them); `dst_y` must cover `height * dst_stride_y` and
/// `dst_uv` `ceil(height / 2) * dst_stride_uv` writable bytes.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn swimble_video_i420_to_nv12(
    y: *const u8,
    u: *const u8,
    v: *const u8,
    stride_y: i32,
    stride_u: i32,
    stride_v: i32,
    width: u32,
    height: u32,
    dst_y: *mut u8,
    dst_stride_y: usize,
    dst_uv: *mut u8,
    dst_stride_uv: usize,
) -> swimble_status_t {
    guarded(|| {
        let (w, h) = (width as usize, height as usize);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let (sy, su, sv) = (stride_y as usize, stride_u as usize, stride_v as usize);
        if y.is_null() || u.is_null() || v.is_null() || dst_y.is_null() || dst_uv.is_null() {
            return SWIMBLE_INVALID_ARG;
        }
        if w == 0
            || h == 0
            || stride_y < 0
            || stride_u < 0
            || stride_v < 0
            || sy < w
            || su < cw
            || sv < cw
            || dst_stride_y < w
            || dst_stride_uv < cw * 2
        {
            return SWIMBLE_INVALID_ARG;
        }
        for row in 0..h {
            std::ptr::copy_nonoverlapping(y.add(row * sy), dst_y.add(row * dst_stride_y), w);
        }
        for row in 0..ch {
            let u_row = std::slice::from_raw_parts(u.add(row * su), cw);
            let v_row = std::slice::from_raw_parts(v.add(row * sv), cw);
            let out = std::slice::from_raw_parts_mut(dst_uv.add(row * dst_stride_uv), cw * 2);
            for ((pair, &cb), &cr) in out.as_chunks_mut::<2>().0.iter_mut().zip(u_row).zip(v_row) {
                pair[0] = cb;
                pair[1] = cr;
            }
        }
        SWIMBLE_OK
    })
}

/// Deliver a capture video frame (borrowed CVPixelBufferRef) to the stream's
/// plugin sink.
///
/// # Safety
/// `cvpixelbuffer` must be NULL or a valid CVPixelBufferRef for the call.
#[no_mangle]
pub unsafe extern "C" fn swimble_capture_deliver_video(
    stream: u64,
    cvpixelbuffer: *mut c_void,
    pts_us: i64,
    flags: u32,
) -> swimble_status_t {
    guarded(|| {
        if cvpixelbuffer.is_null() {
            return SWIMBLE_INVALID_ARG;
        }
        capture::deliver_video(stream, cvpixelbuffer, pts_us, flags)
    })
}

/// Deliver interleaved float PCM (`frames * channels` samples, borrowed) to
/// the stream's plugin sink.
///
/// # Safety
/// `pcm` must point to `frames * channels` readable floats (or be NULL with
/// `frames == 0`).
#[no_mangle]
pub unsafe extern "C" fn swimble_capture_deliver_audio(
    stream: u64,
    pcm: *const f32,
    frames: usize,
    channels: u32,
    sample_rate: u32,
    pts_us: i64,
) -> swimble_status_t {
    guarded(|| {
        let Some(samples) = frames.checked_mul(channels as usize) else {
            return SWIMBLE_INVALID_ARG;
        };
        if channels == 0 || sample_rate == 0 || (pcm.is_null() && samples != 0) {
            return SWIMBLE_INVALID_ARG;
        }
        let pcm = if samples == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(pcm, samples)
        };
        capture::deliver_audio(stream, pcm, channels, sample_rate, pts_us)
    })
}

/// End a capture stream (`status` is `SWIMBLE_OK` on a normal stop).
#[no_mangle]
pub extern "C" fn swimble_capture_end(stream: u64, status: swimble_status_t) -> swimble_status_t {
    guarded(|| capture::end_stream(stream, status))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::testing::c_layout::{compare_layout, Layout};
    use std::mem::{offset_of, size_of};
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn bridge_layout_matches_c_header() {
        let t = |n: &str| format!("SwimbleVideoBridgeV1.{n}");
        let expected: Layout = vec![
            (
                "SwimbleVideoBridgeV1".into(),
                size_of::<SwimbleVideoBridgeV1>(),
            ),
            (
                t("struct_size"),
                offset_of!(SwimbleVideoBridgeV1, struct_size),
            ),
            (t("ctx"), offset_of!(SwimbleVideoBridgeV1, ctx)),
            (
                t("present_pixel_buffer"),
                offset_of!(SwimbleVideoBridgeV1, present_pixel_buffer),
            ),
            (
                t("present_i420"),
                offset_of!(SwimbleVideoBridgeV1, present_i420),
            ),
        ];
        compare_layout("swimble_bridge_layout.c", &["include"], &expected);
    }

    #[test]
    fn bridge_signatures_match_c_header() {
        use crate::plugin_host::testing::c_layout::{
            c_signatures, compare_signatures, field_type_name,
        };
        let Some(c) = c_signatures("swimble_bridge_layout.c", &["include"]) else {
            return;
        };
        type Install = unsafe extern "C" fn(*const SwimbleVideoBridgeV1) -> swimble_status_t;
        type Video = unsafe extern "C" fn(u64, *mut c_void, i64, u32) -> swimble_status_t;
        type Audio =
            unsafe extern "C" fn(u64, *const f32, usize, u32, u32, i64) -> swimble_status_t;
        type End = extern "C" fn(u64, swimble_status_t) -> swimble_status_t;
        type Nv12 = unsafe extern "C" fn(
            *const u8,
            *const u8,
            *const u8,
            i32,
            i32,
            i32,
            u32,
            u32,
            *mut u8,
            usize,
            *mut u8,
            usize,
        ) -> swimble_status_t;
        // The exported functions must have exactly these types.
        let _: Install = swimble_bridge_install;
        let _: Video = swimble_capture_deliver_video;
        let _: Audio = swimble_capture_deliver_audio;
        let _: End = swimble_capture_end;
        let _: Nv12 = swimble_video_i420_to_nv12;
        let v = vec![
            (
                "SwimbleVideoBridgeV1.present_pixel_buffer".to_string(),
                field_type_name(|t: &SwimbleVideoBridgeV1| &t.present_pixel_buffer),
            ),
            (
                "SwimbleVideoBridgeV1.present_i420".to_string(),
                field_type_name(|t: &SwimbleVideoBridgeV1| &t.present_i420),
            ),
            (
                "fn swimble_bridge_install".to_string(),
                std::any::type_name::<Install>(),
            ),
            (
                "fn swimble_capture_deliver_video".to_string(),
                std::any::type_name::<Video>(),
            ),
            (
                "fn swimble_capture_deliver_audio".to_string(),
                std::any::type_name::<Audio>(),
            ),
            (
                "fn swimble_capture_end".to_string(),
                std::any::type_name::<End>(),
            ),
            (
                "fn swimble_video_i420_to_nv12".to_string(),
                std::any::type_name::<Nv12>(),
            ),
        ];
        compare_signatures(&c, &["SwimbleVideoBridgeV1"], &v);
    }

    static PRESENTED: AtomicU64 = AtomicU64::new(0);

    unsafe extern "C" fn present(
        _ctx: *mut c_void,
        surface: u64,
        _pb: *mut c_void,
        _: i64,
        _: u32,
    ) {
        PRESENTED.store(surface, Ordering::SeqCst);
    }

    #[test]
    fn install_copies_and_truncates_by_struct_size() {
        // The bridge is global; video service tests install their own.
        let _g = crate::plugin_host::testing::fake_lock();
        let full = SwimbleVideoBridgeV1 {
            struct_size: struct_size_of::<SwimbleVideoBridgeV1>(),
            ctx: std::ptr::null_mut(),
            present_pixel_buffer: Some(present),
            present_i420: None,
        };
        assert_eq!(unsafe { swimble_bridge_install(&full) }, SWIMBLE_OK);
        let b = video_bridge().unwrap();
        unsafe { (b.present_pixel_buffer.unwrap())(b.ctx, 7, std::ptr::null_mut(), 0, 0) };
        assert_eq!(PRESENTED.load(Ordering::SeqCst), 7);
        let short = SwimbleVideoBridgeV1 {
            struct_size: offset_of!(SwimbleVideoBridgeV1, present_pixel_buffer) as u32,
            ..full
        };
        assert_eq!(unsafe { swimble_bridge_install(&short) }, SWIMBLE_OK);
        assert!(video_bridge().unwrap().present_pixel_buffer.is_none());
        assert_eq!(
            unsafe { swimble_bridge_install(std::ptr::null()) },
            SWIMBLE_OK
        );
        assert!(video_bridge().is_none());
    }

    #[test]
    fn capture_entry_points_validate_arguments() {
        unsafe {
            assert_eq!(
                swimble_capture_deliver_video(1, std::ptr::null_mut(), 0, 0),
                SWIMBLE_INVALID_ARG
            );
            assert_eq!(
                swimble_capture_deliver_audio(1, std::ptr::null(), 4, 2, 48_000, 0),
                SWIMBLE_INVALID_ARG
            );
            assert_eq!(
                swimble_capture_deliver_audio(1, std::ptr::null(), 0, 0, 48_000, 0),
                SWIMBLE_INVALID_ARG
            );
        }
    }

    #[test]
    fn i420_to_nv12_interleaves_chroma_and_respects_strides() {
        // 3x3 frame: chroma is 2x2; source strides padded, destination too.
        let y: Vec<u8> = (0..4 * 3).map(|i| i as u8).collect(); // stride 4
        let u = [10u8, 11, 0, 12, 13, 0]; // stride 3
        let v = [20u8, 21, 0, 22, 23, 0];
        let mut dy = [0u8; 5 * 3];
        let mut duv = [0u8; 6 * 2];
        let status = unsafe {
            swimble_video_i420_to_nv12(
                y.as_ptr(),
                u.as_ptr(),
                v.as_ptr(),
                4,
                3,
                3,
                3,
                3,
                dy.as_mut_ptr(),
                5,
                duv.as_mut_ptr(),
                6,
            )
        };
        assert_eq!(status, SWIMBLE_OK);
        assert_eq!(&dy[0..3], &[0, 1, 2]);
        assert_eq!(&dy[5..8], &[4, 5, 6]);
        assert_eq!(&dy[10..13], &[8, 9, 10]);
        assert_eq!(&duv[0..4], &[10, 20, 11, 21]);
        assert_eq!(&duv[6..10], &[12, 22, 13, 23]);
        let bad = unsafe {
            swimble_video_i420_to_nv12(
                y.as_ptr(),
                u.as_ptr(),
                v.as_ptr(),
                2,
                3,
                3,
                3,
                3,
                dy.as_mut_ptr(),
                5,
                duv.as_mut_ptr(),
                6,
            )
        };
        assert_eq!(bad, SWIMBLE_INVALID_ARG);
    }
}
