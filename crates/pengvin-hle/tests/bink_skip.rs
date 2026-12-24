//! A separate process isolates the installed settings and Bink import table.

use std::ffi::{CString, c_char};
use std::sync::atomic::{AtomicUsize, Ordering};

use pengvin_hle::modules::bink;
use pengvin_hle::settings::{self, Settings, SkipBink, Speakers};

type Export = extern "win64" fn(*mut u32, usize, usize, usize) -> usize;

extern "win64" fn unexpected_decode(_: *mut u32, _: usize, _: usize, _: usize) -> usize {
    usize::MAX
}

static NEXT_OPENED_MOVIE: AtomicUsize = AtomicUsize::new(0);

extern "win64" fn stub_open(_: *mut u32, _: usize, _: usize, _: usize) -> usize {
    NEXT_OPENED_MOVIE.load(Ordering::Acquire)
}

extern "win64" fn stub_ok(_: *mut u32, _: usize, _: usize, _: usize) -> usize {
    0
}

fn bind_with(name: &str, original: Export) -> Export {
    let address = bink::wrap("Bink2Scarlett.dll", name, original as usize);
    // SAFETY: the tested imports use the four-register Bink ABI, with a pointer
    // to the movie header or descriptor first. The stubs above have the same ABI.
    unsafe { std::mem::transmute::<usize, Export>(address) }
}

fn bind(name: &str) -> Export {
    bind_with(name, unexpected_decode)
}

#[repr(C)]
struct TitleOpenInfo {
    folder: *const c_char,
    index: u32,
    _pad: u32,
    full_path: *const c_char,
    movie: usize,
}

#[test]
fn skipped_loop_reaches_early_frames_after_the_last_frame() {
    settings::install(Settings {
        skip_bink: SkipBink::All,
        add_ons: false,
        text_entry: |_| None,
        frame_generation: false,
        dlss: None,
        mute: false,
        speakers: Speakers::Auto,
        keyboard_mouse: false,
        keyboard_to_title: false,
        background_gamepad: false,
        mouse_sensitivity: Default::default(),
        mouse_aim_sensitivity: Default::default(),
        mouse_capture: false,
        fly: None,
        fly_where: false,
        keys: Default::default(),
    });
    let next = bind("BinkNextFrame");
    let start = bind("BinkDoFrameAsyncMulti");
    let wait = bind("BinkDoFrameAsyncWait");
    let seek = bind("BinkGoto");
    let bink_wait = bind("BinkWait");
    let set_os_callbacks = bind_with("BinkSetOSFileCallbacks", stub_ok);
    let open = bind_with("BinkOpen", stub_open);
    let open_with_options = bind_with("BinkOpenWithOptions", stub_open);
    let close = bind_with("BinkClose", stub_ok);

    // Width, height, frame count, current and last frame, rate, divisor, error, flags.
    let mut movie = [1280u32, 720, 64, 1, 0, 30, 1, 0, 0];
    assert_eq!(next(movie.as_mut_ptr(), 0, 0, 0), 0);
    assert_eq!(&movie[3..5], &[64, 64]);

    // BinkSetWillLoop can change the flag after the first skip decision.
    movie[8] |= 0x80;
    for expected in [1, 2, 3] {
        assert_eq!(next(movie.as_mut_ptr(), 0, 0, 0), 0);
        assert_eq!(start(movie.as_mut_ptr(), 0, 0, 0), 1);
        assert_eq!(wait(movie.as_mut_ptr(), u32::MAX as usize, 0, 0), 1);
        assert_eq!(&movie[3..5], &[expected, expected]);
    }
    assert_eq!(seek(movie.as_mut_ptr(), 63, 0, 0), 0);
    assert_eq!(&movie[3..5], &[63, 63]);
    movie[8] &= !0x80;
    assert_eq!(seek(movie.as_mut_ptr(), 1, 0, 0), 0);
    assert_eq!(&movie[3..5], &[64, 64]);
    close(movie.as_mut_ptr(), 0, 0, 0);

    // With the title's OS file callbacks installed, BinkOpenWithOptions receives TitleOpenInfo:
    // in-world phone screens stay decoded under SkipBink::All while TV videos are skipped.
    set_os_callbacks(1usize as *mut u32, 1, 1, 1);
    let phone_path = CString::new(
        "story000:/movies/cutscene_exclusive/clb_steal_mcs1_buddy_shows_video_tmi_phone.bk2",
    )
    .unwrap();
    let tv_path = CString::new("common:/movies/TV/AD_ANGS.bk2").unwrap();
    let phone_info = TitleOpenInfo {
        folder: std::ptr::null(),
        index: 0,
        _pad: 0,
        full_path: phone_path.as_ptr(),
        movie: 0,
    };
    let tv_info = TitleOpenInfo {
        folder: std::ptr::null(),
        index: 0,
        _pad: 0,
        full_path: tv_path.as_ptr(),
        movie: 0,
    };

    let mut handle = [1920u32, 1080, 300, 1, 0, 30, 1, 0, 0];
    NEXT_OPENED_MOVIE.store(handle.as_mut_ptr() as usize, Ordering::Release);
    assert_eq!(
        open_with_options(
            &phone_info as *const TitleOpenInfo as *mut u32,
            0,
            0x104440,
            0
        ),
        handle.as_mut_ptr() as usize
    );
    assert_eq!(
        bink_wait(handle.as_mut_ptr(), 0, 0, 0),
        usize::MAX,
        "in-world phone screen must forward to the Bink DLL instead of skipping"
    );
    assert_eq!(
        &handle[3..5],
        &[1, 0],
        "unskipped phone movie keeps its frame counters"
    );
    close(handle.as_mut_ptr(), 0, 0, 0);

    // Reusing the same handle address for a TV broadcast must clear the prior keep state and skip.
    assert_eq!(
        open_with_options(&tv_info as *const TitleOpenInfo as *mut u32, 0, 0x104440, 0),
        handle.as_mut_ptr() as usize
    );
    assert_eq!(
        bink_wait(handle.as_mut_ptr(), 0, 0, 0),
        0,
        "TV broadcast still skips under SkipBink::All"
    );
    assert_eq!(&handle[3..5], &[300, 300]);
    close(handle.as_mut_ptr(), 0, 0, 0);

    // Plain BinkOpen keeps treating its name as a C string even after OS callbacks are installed.
    let mut plain = [1920u32, 1080, 300, 1, 0, 30, 1, 0, 0];
    NEXT_OPENED_MOVIE.store(plain.as_mut_ptr() as usize, Ordering::Release);
    assert_eq!(open(phone_path.as_ptr() as *mut u32, 0, 0, 0), plain.as_mut_ptr() as usize);
    assert_eq!(bink_wait(plain.as_mut_ptr(), 0, 0, 0), usize::MAX);
    close(plain.as_mut_ptr(), 0, 0, 0);
}
