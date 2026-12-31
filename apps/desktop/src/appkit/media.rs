use super::*;
use crate::{artifact::MediaSource, runtime::AbortHandle, ui::Application};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
};

#[link(name = "AVKit", kind = "framework")]
unsafe extern "C" {}

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVURLAssetReferenceRestrictionsKey: Id;
    static _dispatch_main_q: u8;
    fn dispatch_time(when: u64, delta: i64) -> u64;
    fn dispatch_after(when: u64, queue: *const u8, block: *const c_void);
}

thread_local! {
    static LOADERS: RefCell<HashMap<Id, Loader>> = RefCell::default();
}

struct Loader {
    source: MediaSource,
    app: Rc<dyn Application>,
    view: Id,
    requests: HashMap<Id, Pending>,
}

struct Pending {
    serial: u64,
    abort: Option<AbortHandle>,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Time {
    value: i64,
    scale: i32,
    flags: u32,
    epoch: i64,
}
unsafe impl objc2::encode::Encode for Time {
    const ENCODING: objc2::encode::Encoding = objc2::encode::Encoding::Struct(
        "?",
        &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING],
    );
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TimeRange {
    start: Time,
    duration: Time,
}
unsafe impl objc2::encode::Encode for TimeRange {
    const ENCODING: objc2::encode::Encoding =
        objc2::encode::Encoding::Struct("?", &[Time::ENCODING, Time::ENCODING]);
}
fn buffered(view: Id) -> f64 {
    let av = msg!(view,c"player"; Id);
    let item = msg!(av,c"currentItem";Id);
    let ranges = msg!(item,c"loadedTimeRanges"; Id);
    let count = msg!(ranges,c"count"; usize);
    if count == 0 {
        return 0.;
    }
    let current: Time =
        unsafe { objc2::msg_send![av.cast::<objc2::runtime::AnyObject>(), currentTime] };
    let now = current.value as f64 / current.scale as f64;
    for i in 0..count {
        let value = msg!(ranges,c"objectAtIndex:", i => usize; Id);
        let range: TimeRange = unsafe {
            objc2::msg_send![value.cast::<objc2::runtime::AnyObject>(), CMTimeRangeValue]
        };
        let start = range.start.value as f64 / range.start.scale as f64;
        let end = start + range.duration.value as f64 / range.duration.scale as f64;
        if start <= now && now < end {
            return end - now;
        }
    }
    0.
}

fn complete(delegate: Id, request: Id, serial: u64, bytes: Option<&[u8]>) {
    let found = LOADERS.with_borrow_mut(|loaders| {
        let loader = loaders.get_mut(&delegate)?;
        if loader.requests.get(&request)?.serial != serial {
            return None;
        }
        loader.requests.remove(&request);
        Some(loader.source.current(&loader.app.snapshot()))
    });
    let Some(current) = found else { return };
    if msg!(request, c"isCancelled"; Bool) == false as Bool {
        if let Some(data) = bytes.filter(|_| current) {
            let chunk = msg!(class(c"NSData"), c"dataWithBytes:length:", data.as_ptr() => *const u8, data.len() => usize; Id);
            let range = msg!(request, c"dataRequest"; Id);
            msg!(range, c"respondWithData:", chunk => Id);
            if !serve(delegate, request) {
                fail(request);
            }
        } else {
            fail(request);
        }
    }
    msg!(request, c"release");
}

fn fail(request: Id) {
    let error = msg!(class(c"NSError"), c"errorWithDomain:code:userInfo:", ns("YCoding.Artifact") => Id, 1isize => isize, NIL => Id; Id);
    msg!(request, c"finishLoadingWithError:", error => Id);
}

fn serve(delegate: Id, request: Id) -> bool {
    let Some((source, app, view)) = LOADERS.with_borrow(|loaders| {
        let loader = loaders.get(&delegate)?;
        (loader.requests.len() < 8 && !loader.requests.contains_key(&request))
            .then(|| (loader.source.clone(), loader.app.clone(), loader.view))
    }) else {
        return false;
    };
    if !source.current(&app.snapshot()) {
        return false;
    }
    let info = msg!(request, c"contentInformationRequest"; Id);
    if !info.is_null() {
        msg!(info, c"setContentType:", ns(source.content_type) => Id);
        msg!(info, c"setContentLength:", source.size as i64 => i64);
        msg!(info, c"setByteRangeAccessSupported:", true as Bool => Bool);
    }
    let range = msg!(request, c"dataRequest"; Id);
    if range.is_null() {
        msg!(request, c"finishLoading");
        return true;
    }
    let offset = msg!(range, c"currentOffset"; i64);
    let start = msg!(range, c"requestedOffset"; i64);
    let length = msg!(range, c"requestedLength"; isize);
    if offset < 0 || start < 0 || length < 0 || offset < start {
        return false;
    }
    let end = if msg!(range, c"requestsAllDataToEndOfResource"; Bool) != false as Bool {
        source.size
    } else {
        source
            .size
            .min((start as u64).saturating_add(length as u64))
    };

    let offset = offset as u64;
    if offset >= end {
        msg!(request, c"finishLoading");
        return true;
    }
    static SERIAL: AtomicU64 = AtomicU64::new(1);
    let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    let key = (delegate as usize, request as usize);
    if offset > start as u64 && buffered(view) > 2.0 {
        msg!(request,c"retain"; Id);
        LOADERS.with_borrow_mut(|loaders| {
            if let Some(loader) = loaders.get_mut(&delegate) {
                loader.requests.insert(
                    request,
                    Pending {
                        serial,
                        abort: None,
                    },
                );
            }
        });
        let resume = block2::RcBlock::new(move || {
            let delegate = key.0 as Id;
            let request = key.1 as Id;
            let found = LOADERS.with_borrow_mut(|loaders| {
                let loader = loaders.get_mut(&delegate)?;
                if loader.requests.get(&request)?.serial != serial {
                    return None;
                }
                loader.requests.remove(&request)
            });
            if found.is_some() {
                if msg!(request,c"isCancelled"; Bool) == false as Bool && !serve(delegate, request)
                {
                    fail(request);
                }
                msg!(request, c"release");
            }
        });
        unsafe {
            dispatch_after(
                dispatch_time(0, 150_000_000),
                &raw const _dispatch_main_q,
                block2::RcBlock::as_ptr(&resume).cast(),
            )
        };
        return true;
    }
    let reply = Box::new(move |bytes: Option<Vec<u8>>| {
        objc2::rc::autoreleasepool(|_| {
            let block = block2::RcBlock::new(move || {
                complete(key.0 as Id, key.1 as Id, serial, bytes.as_deref())
            });
            let delay = if offset == start as u64 {
                0
            } else {
                33_000_000
            };
            unsafe {
                dispatch_after(
                    dispatch_time(0, delay),
                    &raw const _dispatch_main_q,
                    block2::RcBlock::as_ptr(&block).cast(),
                )
            };
        });
    });
    let Some(abort) = app.media_range(
        &source,
        offset,
        (end - offset).min(crate::artifact::READ_CHUNK_BYTES as u64) as u32,
        reply,
    ) else {
        return false;
    };
    msg!(request, c"retain"; Id);
    LOADERS.with_borrow_mut(|loaders| {
        if let Some(loader) = loaders.get_mut(&delegate) {
            loader.requests.insert(
                request,
                Pending {
                    serial,
                    abort: Some(abort),
                },
            );
            true
        } else {
            abort.abort();
            msg!(request, c"release");
            false
        }
    })
}

extern "C" fn load(delegate: Id, _: Sel, _: Id, request: Id) -> Bool {
    serve(delegate, request) as Bool
}

extern "C" fn cancel(delegate: Id, _: Sel, _: Id, request: Id) {
    if let Some(pending) =
        LOADERS.with_borrow_mut(|loaders| loaders.get_mut(&delegate)?.requests.remove(&request))
    {
        if let Some(abort) = pending.abort {
            abort.abort();
        }
        msg!(request, c"release");
    }
}

fn stop(delegate: Id) {
    if let Some(loader) = LOADERS.with_borrow_mut(|loaders| loaders.remove(&delegate)) {
        for (request, pending) in loader.requests {
            if let Some(abort) = pending.abort {
                abort.abort();
            }
            if msg!(request, c"isCancelled"; Bool) == false as Bool {
                fail(request);
            }
            msg!(request, c"release");
        }
    }
}

extern "C" fn closed(delegate: Id, _: Sel, notification: Id) {
    let panel = msg!(notification, c"object"; Id);
    let view = msg!(panel, c"contentView"; Id);
    msg!(view, c"setPlayer:", NIL => Id);
    stop(delegate);
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Rect(f64, f64, f64, f64);

pub(crate) struct Player {
    pub source: MediaSource,
    pub native: Option<gpui::NativeView>,
    view: Id,
    delegate: Id,
    panel: Id,
}

impl Player {
    pub(crate) fn open(source: MediaSource, app: Rc<dyn Application>) -> Option<Self> {
        Self::create(source, app, None, false)
    }

    pub(crate) fn inline(
        source: MediaSource,
        app: Rc<dyn Application>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
        muted: bool,
    ) -> Option<Self> {
        Self::create(source, app, Some((window, cx)), muted)
    }

    fn create(
        source: MediaSource,
        app: Rc<dyn Application>,
        inline: Option<(&mut gpui::Window, &mut gpui::App)>,
        muted: bool,
    ) -> Option<Self> {
        if !source.current(&app.snapshot()) {
            return None;
        }
        let name = c"YCodingArtifactPlayerDelegate";
        let mut ty = class(name);
        if ty.is_null() {
            let encoding = if cfg!(target_arch = "aarch64") {
                c"B@:@@"
            } else {
                c"c@:@@"
            };
            ty = subclass(
                c"NSObject",
                name,
                &[
                    (
                        c"resourceLoader:shouldWaitForLoadingOfRequestedResource:",
                        load as *const (),
                        encoding,
                    ),
                    (
                        c"resourceLoader:didCancelLoadingRequest:",
                        cancel as *const (),
                        c"v@:@@",
                    ),
                    (c"windowWillClose:", closed as *const (), c"v@:@"),
                ],
            )?;
        }
        let url = msg!(class(c"NSURL"), c"URLWithString:", ns(&format!("ycoding-evidence://selected/clip.{}",source.extension)) => Id; Id);
        let forbid =
            msg!(class(c"NSNumber"), c"numberWithUnsignedInteger:", 0xffffusize => usize; Id);
        let restrictions = unsafe { AVURLAssetReferenceRestrictionsKey };
        let options = msg!(class(c"NSDictionary"), c"dictionaryWithObject:forKey:", forbid => Id, restrictions => Id; Id);
        let asset =
            msg!(class(c"AVURLAsset"), c"URLAssetWithURL:options:", url => Id, options => Id; Id);
        let loader = msg!(asset, c"resourceLoader"; Id);
        if loader.is_null() || class(c"AVPlayerView").is_null() {
            return None;
        }
        let delegate = msg!(ty,c"new"; Id);
        let rect = Rect(0., 0., 720., 420.);
        let panel = if inline.is_some() {
            NIL
        } else {
            let panel = msg!(class(c"NSPanel"), c"alloc"; Id);
            msg!(panel, c"initWithContentRect:styleMask:backing:defer:", rect => Rect, 11usize => usize, 2usize => usize, false as Bool => Bool; Id)
        };
        let mut player = Self {
            source,
            native: None,
            view: NIL,
            delegate,
            panel,
        };
        msg!(panel,c"setReleasedWhenClosed:", false as Bool => Bool);
        msg!(panel,c"setDelegate:", delegate => Id);
        msg!(panel,c"setTitle:", ns(&crate::view::safe_text(&player.source.target.name)) => Id);
        LOADERS.with_borrow_mut(|loaders| {
            loaders.insert(
                delegate,
                Loader {
                    source: player.source.clone(),
                    app,
                    view: NIL,
                    requests: HashMap::new(),
                },
            )
        });
        let main = (&raw const _dispatch_main_q).cast::<c_void>();
        msg!(loader, c"setDelegate:queue:", delegate => Id, main => *const c_void);
        let item = msg!(class(c"AVPlayerItem"), c"playerItemWithAsset:",asset => Id; Id);
        msg!(item, c"setPreferredForwardBufferDuration:", 1.5f64 => f64);
        let av = msg!(class(c"AVPlayer"), c"playerWithPlayerItem:",item => Id; Id);
        msg!(av, c"setAllowsExternalPlayback:", false as Bool => Bool);
        let view = msg!(class(c"AVPlayerView"), c"alloc"; Id);
        let view = msg!(view,c"initWithFrame:", rect => Rect; Id);
        player.view = view;
        if view.is_null() || av.is_null() {
            return None;
        }
        msg!(view, c"setShowsFullScreenToggleButton:", inline.is_none() as Bool => Bool);
        LOADERS.with_borrow_mut(|loaders| {
            if let Some(loader) = loaders.get_mut(&delegate) {
                loader.view = view;
            }
        });
        msg!(view, c"setPlayer:", av => Id);
        if let Some((window, cx)) = inline {
            let ptr = std::ptr::NonNull::new(view)?;
            player.native = Some(unsafe { gpui::NativeView::new(ptr, window, cx) }.ok()?);
        } else {
            msg!(panel, c"setContentView:", view => Id);
        }
        if !panel.is_null() && !muted {
            msg!(panel, c"center");
            msg!(panel,c"makeKeyAndOrderFront:", NIL => Id);
        }
        if muted {
            msg!(av, c"setMuted:", true as Bool => Bool);
        }
        msg!(av, c"play");
        Some(player)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        msg!(self.panel,c"setDelegate:", NIL => Id);
        let av = msg!(self.view,c"player"; Id);
        msg!(av, c"pause");
        msg!(self.view, c"setPlayer:", NIL => Id);
        stop(self.delegate);
        msg!(self.view, c"release");
        msg!(self.panel, c"close");
        msg!(self.panel, c"release");
        msg!(self.delegate, c"release");
    }
}

#[cfg(feature = "visual-fixture")]
pub(crate) fn fixture_poster(png: &[u8]) -> Option<Vec<u8>> {
    let data = msg!(class(c"NSData"), c"dataWithBytes:length:",png.as_ptr() => *const u8,png.len() => usize; Id);
    let image = msg!(class(c"NSBitmapImageRep"),c"imageRepWithData:",data => Id; Id);
    let properties = msg!(class(c"NSDictionary"),c"dictionary"; Id);
    let jpeg =
        msg!(image,c"representationUsingType:properties:",3usize => usize, properties => Id; Id);
    let bytes = msg!(jpeg,c"bytes"; *const u8);
    let length = msg!(jpeg,c"length"; usize);
    if bytes.is_null() || !(1..=1_048_576).contains(&length) {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts(bytes, length) }.to_vec())
}

#[cfg(feature = "visual-fixture")]
impl Player {
    pub(crate) fn check_audio(&self) -> Result<(), String> {
        let av = msg!(self.view,c"player"; Id);
        let item = msg!(av,c"currentItem"; Id);
        let tracks = msg!(item,c"tracks"; Id);
        let audio = (0..msg!(tracks,c"count"; usize)).any(|i| {
            let track = msg!(tracks,c"objectAtIndex:",i => usize; Id);
            let asset = msg!(track,c"assetTrack"; Id);
            msg!(track,c"isEnabled"; Bool) != false as Bool
                && rust_string(msg!(asset,c"mediaType"; Id)) == "soun"
        });
        if !audio
            || msg!(av,c"isMuted"; Bool) == false as Bool
            || msg!(self.view,c"controlsStyle"; isize) == 0
        {
            return Err("Missing muted audio track or native playback controls".into());
        }
        msg!(av,c"setVolume:",0.5f32 => f32);
        if (msg!(av,c"volume"; f32) - 0.5).abs() > 0.01 {
            return Err("Audio volume did not change".into());
        }
        Ok(())
    }

    pub(crate) fn released() -> bool {
        LOADERS.with_borrow(|loaders| loaders.is_empty())
    }

    pub(crate) fn hidden(source: MediaSource, app: Rc<dyn Application>) -> Option<Self> {
        Self::create(source, app, None, true)
    }

    pub(crate) fn sample(&self, seek: bool) -> Result<f64, String> {
        let av = msg!(self.view, c"player"; Id);
        let item = msg!(av, c"currentItem"; Id);
        if msg!(item, c"status"; isize) == 2 {
            let err = msg!(item,c"error"; Id);
            return Err(rust_string(msg!(err,c"localizedDescription"; Id)));
        }
        if seek {
            let time = Time {
                value: if self.native.is_some() { 2 } else { 22 },
                scale: 1,
                flags: 1,
                epoch: 0,
            };
            if self.native.is_some() {
                let zero = Time { value: 0, ..time };
                msg!(av,c"seekToTime:toleranceBefore:toleranceAfter:",time => Time,zero => Time,zero => Time);
            } else {
                msg!(av,c"seekToTime:", time => Time);
            }
        }
        let time: Time =
            unsafe { objc2::msg_send![av.cast::<objc2::runtime::AnyObject>(), currentTime] };
        Ok(time.value as f64 / time.scale as f64)
    }
}
