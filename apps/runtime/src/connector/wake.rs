use futures_util::FutureExt as _;
use std::{
    collections::hash_map::RandomState,
    future::pending,
    hash::{BuildHasher as _, Hasher as _},
    time::{Duration, Instant, SystemTime},
};

const SLEEP_JUMP_THRESHOLD: Duration = Duration::from_secs(2);

pub(super) fn jittered_delay(base: Duration) -> Duration {
    let entropy = RandomState::new().build_hasher().finish();
    jitter_duration(base, entropy)
}

pub(super) fn jitter_duration(base: Duration, entropy: u64) -> Duration {
    if base.is_zero() {
        return Duration::ZERO;
    }
    let quarter = base.as_nanos() / 4;
    let extra = (quarter.saturating_mul((entropy % 10_001) as u128)) / 10_000;
    let extra_ns = u64::try_from(extra).unwrap_or(u64::MAX);
    base.saturating_add(Duration::from_nanos(extra_ns))
}

#[derive(Debug, Clone, Copy)]
pub(super) struct SleepClock {
    last_wall: SystemTime,
    last_mono: Instant,
}

impl SleepClock {
    pub(super) fn new() -> Self {
        Self {
            last_wall: SystemTime::now(),
            last_mono: Instant::now(),
        }
    }

    pub(super) fn reset(&mut self) {
        self.last_wall = SystemTime::now();
        self.last_mono = Instant::now();
    }

    pub(super) fn check(&mut self) -> Option<Duration> {
        let now_wall = SystemTime::now();
        let now_mono = Instant::now();
        let jump = detect_jump_from(self.last_wall, self.last_mono, now_wall, now_mono);
        self.last_wall = now_wall;
        self.last_mono = now_mono;
        jump
    }
}

pub(super) fn detect_jump_from(
    prev_wall: SystemTime,
    prev_mono: Instant,
    now_wall: SystemTime,
    now_mono: Instant,
) -> Option<Duration> {
    let wall_elapsed = now_wall.duration_since(prev_wall).unwrap_or(Duration::ZERO);
    let mono_elapsed = now_mono.saturating_duration_since(prev_mono);
    let drift = wall_elapsed.saturating_sub(mono_elapsed);
    (drift >= SLEEP_JUMP_THRESHOLD).then_some(drift)
}

#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "linux"
))]
mod net_monitor {
    use compio::runtime::fd::PollFd;
    use std::{
        io,
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
    };

    pub(super) struct NetworkMonitor {
        fd: Option<PollFd<OwnedFd>>,
    }

    impl NetworkMonitor {
        pub(super) fn new() -> Self {
            Self {
                fd: open_socket().and_then(|fd| PollFd::new(fd).ok()),
            }
        }

        pub(super) fn drain_pending(&mut self) {
            let Some(fd) = &self.fd else {
                return;
            };
            let mut buf = [0u8; 2048];
            for _ in 0..64 {
                match read_nonblocking(fd.as_raw_fd(), &mut buf) {
                    Ok(0) => break,
                    Ok(_) => continue,
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) if err.raw_os_error() == Some(libc::ENOBUFS) => break,
                    Err(_) => {
                        self.fd = None;
                        break;
                    }
                }
            }
        }

        pub(super) async fn wait(&mut self) {
            loop {
                let Some(fd) = &self.fd else {
                    return std::future::pending().await;
                };
                let mut buf = [0u8; 2048];
                let ready = std::future::poll_fn(|cx| {
                    fd.poll_read_with(cx, |owned| read_nonblocking(owned.as_raw_fd(), &mut buf))
                })
                .await;
                match ready {
                    Ok(0) => {
                        self.fd = None;
                    }
                    Ok(n) if route_message_relevant(&buf[..n]) => return,
                    Ok(_) => ycoding_core::exec::yield_now().await,
                    Err(err) if err.raw_os_error() == Some(libc::ENOBUFS) => return,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        self.fd = None;
                    }
                }
            }
        }
    }

    fn read_nonblocking(raw_fd: std::os::fd::RawFd, buf: &mut [u8]) -> io::Result<usize> {
        let rc = unsafe { libc::read(raw_fd, buf.as_mut_ptr().cast(), buf.len()) };
        if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(rc as usize)
        }
    }

    #[cfg(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    ))]
    fn open_socket() -> Option<OwnedFd> {
        let raw = unsafe { libc::socket(libc::PF_ROUTE, libc::SOCK_RAW, 0) };
        if raw < 0 {
            return None;
        }
        let owned = unsafe { OwnedFd::from_raw_fd(raw) };
        let fd_flags = unsafe { libc::fcntl(owned.as_raw_fd(), libc::F_GETFD) };
        if fd_flags < 0
            || unsafe {
                libc::fcntl(
                    owned.as_raw_fd(),
                    libc::F_SETFD,
                    fd_flags | libc::FD_CLOEXEC,
                )
            } < 0
        {
            return None;
        }
        let status_flags = unsafe { libc::fcntl(owned.as_raw_fd(), libc::F_GETFL) };
        if status_flags < 0
            || unsafe {
                libc::fcntl(
                    owned.as_raw_fd(),
                    libc::F_SETFL,
                    status_flags | libc::O_NONBLOCK,
                )
            } < 0
        {
            return None;
        }
        Some(owned)
    }

    #[cfg(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    ))]
    fn route_message_relevant(buf: &[u8]) -> bool {
        const RTM_ADD: u8 = 0x1;
        const RTM_DELETE: u8 = 0x2;
        const RTM_CHANGE: u8 = 0x3;
        const RTM_NEWADDR: u8 = 0xc;
        const RTM_DELADDR: u8 = 0xd;
        const RTM_IFINFO: u8 = 0xe;
        #[cfg(target_os = "macos")]
        const RTM_IFINFO2: u8 = 0x12;

        let mut offset = 0usize;
        while offset + 4 <= buf.len() {
            let msglen = u16::from_ne_bytes([buf[offset], buf[offset + 1]]) as usize;
            let rtm_type = buf[offset + 3];
            if matches!(
                rtm_type,
                RTM_ADD | RTM_DELETE | RTM_CHANGE | RTM_NEWADDR | RTM_DELADDR | RTM_IFINFO
            ) {
                return true;
            }
            #[cfg(target_os = "macos")]
            if rtm_type == RTM_IFINFO2 {
                return true;
            }
            if msglen < 4 || offset + msglen > buf.len() {
                break;
            }
            offset += msglen;
        }
        false
    }

    #[cfg(all(test, target_os = "macos"))]
    #[test]
    fn route_and_address_changes_wake_but_route_lookups_do_not() {
        for message in [1, 2, 3, 0xc, 0xd, 0xe, 0x12] {
            assert!(route_message_relevant(&[4, 0, 5, message]));
        }
        assert!(!route_message_relevant(&[4, 0, 5, 4]));
    }

    #[cfg(target_os = "linux")]
    fn open_socket() -> Option<OwnedFd> {
        let raw = unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_RAW | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                libc::NETLINK_ROUTE,
            )
        };
        if raw < 0 {
            return None;
        }
        let owned = unsafe { OwnedFd::from_raw_fd(raw) };
        let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
        addr.nl_groups = (libc::RTMGRP_LINK
            | libc::RTMGRP_IPV4_IFADDR
            | libc::RTMGRP_IPV6_IFADDR
            | libc::RTMGRP_IPV4_ROUTE
            | libc::RTMGRP_IPV6_ROUTE) as u32;
        let rc = unsafe {
            libc::bind(
                owned.as_raw_fd(),
                (&raw const addr).cast(),
                std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
            )
        };
        if rc < 0 {
            return None;
        }
        Some(owned)
    }

    #[cfg(all(test, target_os = "linux"))]
    #[test]
    fn netlink_watches_link_address_and_route_changes_for_both_families() {
        let fd = open_socket().unwrap();
        let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of_val(&addr) as libc::socklen_t;
        assert_eq!(
            unsafe { libc::getsockname(fd.as_raw_fd(), (&raw mut addr).cast(), &mut len) },
            0
        );
        for group in [
            libc::RTMGRP_LINK,
            libc::RTMGRP_IPV4_IFADDR,
            libc::RTMGRP_IPV6_IFADDR,
            libc::RTMGRP_IPV4_ROUTE,
            libc::RTMGRP_IPV6_ROUTE,
        ] {
            assert_ne!(addr.nl_groups & group as u32, 0);
        }
    }

    #[cfg(target_os = "linux")]
    fn route_message_relevant(buf: &[u8]) -> bool {
        buf.len() >= 16
    }
}

#[cfg(windows)]
mod net_monitor {
    use std::{
        collections::BTreeMap,
        ffi::c_void,
        ptr,
        sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
        },
    };
    use windows_sys::Win32::{
        Foundation::{HANDLE, NO_ERROR},
        NetworkManagement::IpHelper::{
            CancelMibChangeNotify2, MIB_NOTIFICATION_TYPE, NotifyIpInterfaceChange,
            NotifyRouteChange2, NotifyUnicastIpAddressChange,
        },
        Networking::WinSock::AF_UNSPEC,
    };

    static NEXT: AtomicUsize = AtomicUsize::new(1);
    static SIGNALS: Mutex<BTreeMap<usize, async_channel::Sender<()>>> = Mutex::new(BTreeMap::new());

    unsafe extern "system" fn changed<T>(
        ctx: *const c_void,
        _: *const T,
        _: MIB_NOTIFICATION_TYPE,
    ) {
        if let Some(signal) = SIGNALS
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(&ctx.addr())
        {
            let _ = signal.try_send(());
        }
    }

    pub(super) struct NetworkMonitor {
        handles: [HANDLE; 3],
        id: usize,
        rx: async_channel::Receiver<()>,
    }

    impl NetworkMonitor {
        pub(super) fn new() -> Self {
            let (tx, rx) = async_channel::bounded(1);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            SIGNALS
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .insert(id, tx);
            let ctx = ptr::without_provenance(id);
            let mut handles = [ptr::null_mut(); 3];
            let results = unsafe {
                [
                    NotifyRouteChange2(AF_UNSPEC, Some(changed), ctx, false, &mut handles[0]),
                    NotifyIpInterfaceChange(AF_UNSPEC, Some(changed), ctx, false, &mut handles[1]),
                    NotifyUnicastIpAddressChange(
                        AF_UNSPEC,
                        Some(changed),
                        ctx,
                        false,
                        &mut handles[2],
                    ),
                ]
            };
            for (handle, status) in handles.iter_mut().zip(results) {
                if status != NO_ERROR {
                    *handle = ptr::null_mut();
                    tracing::warn!(status, "remote network notification registration failed");
                }
            }
            Self { handles, id, rx }
        }

        pub(super) fn drain_pending(&mut self) {
            let _ = self.rx.try_recv();
        }

        pub(super) async fn wait(&mut self) {
            if self.rx.recv().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }

    impl Drop for NetworkMonitor {
        fn drop(&mut self) {
            SIGNALS
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .remove(&self.id);
            for handle in self.handles {
                if !handle.is_null() {
                    let status = unsafe { CancelMibChangeNotify2(handle) };
                    if status != NO_ERROR {
                        tracing::warn!(status, "remote network notification cancellation failed");
                    }
                }
            }
        }
    }

    #[cfg(test)]
    #[test]
    fn windows_network_callbacks_coalesce_and_unregister() {
        let monitor = NetworkMonitor::new();
        assert!(monitor.handles.iter().all(|handle| !handle.is_null()));
        let ctx = ptr::without_provenance(monitor.id);
        for _ in 0..5 {
            unsafe { changed::<c_void>(ctx, ptr::null(), 0) };
        }
        assert_eq!(monitor.rx.len(), 1);
        let rx = monitor.rx.clone();
        drop(monitor);
        assert!(rx.is_closed());
    }
}

#[cfg(not(any(
    windows,
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "linux"
)))]
mod net_monitor {
    pub(super) struct NetworkMonitor;

    impl NetworkMonitor {
        pub(super) fn new() -> Self {
            Self
        }

        pub(super) fn drain_pending(&mut self) {}

        pub(super) async fn wait(&mut self) {
            std::future::pending().await
        }
    }
}

#[cfg(target_os = "macos")]
mod power_monitor {
    use std::{
        ffi::c_void,
        ptr,
        sync::{
            Arc,
            atomic::{AtomicU32, Ordering},
        },
    };

    const K_IO_MESSAGE_CAN_SYSTEM_SLEEP: u32 = 0xe000_0270;
    const K_IO_MESSAGE_SYSTEM_WILL_SLEEP: u32 = 0xe000_0280;
    const K_IO_MESSAGE_SYSTEM_HAS_POWERED_ON: u32 = 0xe000_0300;

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IORegisterForSystemPower(
            refcon: *mut c_void,
            port_ref: *mut *mut c_void,
            callback: extern "C" fn(*mut c_void, u32, u32, *mut c_void),
            notifier: *mut u32,
        ) -> u32;
        fn IODeregisterForSystemPower(notifier: *mut u32) -> i32;
        fn IONotificationPortSetDispatchQueue(notify: *mut c_void, queue: *mut c_void);
        fn IONotificationPortDestroy(notify: *mut c_void);
        fn IOAllowPowerChange(kernel_port: u32, notification_id: isize) -> i32;
        fn IOServiceClose(connect: u32) -> i32;
    }

    unsafe extern "C" {
        fn dispatch_queue_create(label: *const libc::c_char, attr: *const c_void) -> *mut c_void;
        fn dispatch_sync_f(
            queue: *mut c_void,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
        fn dispatch_release(object: *mut c_void);
    }

    struct PowerContext {
        root_port: AtomicU32,
        tx: async_channel::Sender<()>,
    }

    extern "C" fn power_callback(
        refcon: *mut c_void,
        _service: u32,
        message_type: u32,
        message_argument: *mut c_void,
    ) {
        if refcon.is_null() {
            return;
        }
        let ctx = unsafe { &*(refcon.cast::<PowerContext>()) };
        match message_type {
            K_IO_MESSAGE_CAN_SYSTEM_SLEEP | K_IO_MESSAGE_SYSTEM_WILL_SLEEP => {
                let port = ctx.root_port.load(Ordering::Acquire);
                if port != 0 {
                    unsafe {
                        IOAllowPowerChange(port, message_argument as isize);
                    }
                }
            }
            K_IO_MESSAGE_SYSTEM_HAS_POWERED_ON => {
                let _ = ctx.tx.try_send(());
            }
            _ => {}
        }
    }

    extern "C" fn noop_barrier(_ctx: *mut c_void) {}

    pub(super) struct PowerMonitor {
        root_port: u32,
        notifier: u32,
        port: *mut c_void,
        queue: *mut c_void,
        ctx: *const PowerContext,
        rx: async_channel::Receiver<()>,
    }

    unsafe impl Send for PowerMonitor {}

    impl PowerMonitor {
        pub(super) fn start() -> Option<Self> {
            let queue =
                unsafe { dispatch_queue_create(c"ycoding.connector.power".as_ptr(), ptr::null()) };
            if queue.is_null() {
                return None;
            }
            let (tx, rx) = async_channel::bounded(1);
            let ctx = Arc::into_raw(Arc::new(PowerContext {
                root_port: AtomicU32::new(0),
                tx,
            }));
            let mut port: *mut c_void = ptr::null_mut();
            let mut notifier: u32 = 0;
            let root_port = unsafe {
                IORegisterForSystemPower(
                    ctx.cast_mut().cast(),
                    &mut port,
                    power_callback,
                    &mut notifier,
                )
            };
            if root_port == 0 || port.is_null() || notifier == 0 {
                if notifier != 0 {
                    unsafe {
                        IODeregisterForSystemPower(&mut notifier);
                    }
                }
                if !port.is_null() {
                    unsafe {
                        IONotificationPortDestroy(port);
                    }
                }
                if root_port != 0 {
                    unsafe {
                        IOServiceClose(root_port);
                    }
                }
                unsafe {
                    dispatch_release(queue);
                    drop(Arc::from_raw(ctx));
                }
                return None;
            }
            unsafe {
                (*ctx).root_port.store(root_port, Ordering::Release);
                IONotificationPortSetDispatchQueue(port, queue);
            }
            Some(Self {
                root_port,
                notifier,
                port,
                queue,
                ctx,
                rx,
            })
        }

        pub(super) fn drain_pending(&self) {
            while self.rx.try_recv().is_ok() {}
        }

        pub(super) async fn wait(&self) {
            if self.rx.recv().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }

    impl Drop for PowerMonitor {
        fn drop(&mut self) {
            unsafe {
                IODeregisterForSystemPower(&mut self.notifier);
                IONotificationPortDestroy(self.port);
                IOServiceClose(self.root_port);
                dispatch_sync_f(self.queue, ptr::null_mut(), noop_barrier);
                dispatch_release(self.queue);
                drop(Arc::from_raw(self.ctx));
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod power_monitor {
    pub(super) struct PowerMonitor;

    impl PowerMonitor {
        pub(super) fn start() -> Option<Self> {
            None
        }

        pub(super) fn drain_pending(&self) {}

        pub(super) async fn wait(&self) {
            std::future::pending().await
        }
    }
}

pub(super) struct WakeMonitor {
    net: net_monitor::NetworkMonitor,
    power: Option<power_monitor::PowerMonitor>,
    clock: SleepClock,
    next_wake: Instant,
    manual_rx: Option<async_channel::Receiver<()>>,
}

impl WakeMonitor {
    pub(super) fn new() -> Self {
        Self {
            net: net_monitor::NetworkMonitor::new(),
            power: power_monitor::PowerMonitor::start(),
            clock: SleepClock::new(),
            next_wake: Instant::now(),
            manual_rx: None,
        }
    }

    #[cfg(test)]
    pub(super) fn for_test() -> (Self, async_channel::Sender<()>) {
        let (tx, rx) = async_channel::bounded(4);
        let monitor = Self {
            net: net_monitor::NetworkMonitor::new(),
            power: None,
            clock: SleepClock::new(),
            next_wake: Instant::now(),
            manual_rx: Some(rx),
        };
        (monitor, tx)
    }

    pub(super) fn reset_clock(&mut self) {
        self.clock.reset();
    }

    pub(super) fn check_sleep_jump(&mut self) -> Option<Duration> {
        self.clock.check()
    }

    pub(super) fn drain_pending(&mut self) {
        self.net.drain_pending();
        if let Some(power) = &self.power {
            power.drain_pending();
        }
        if let Some(rx) = &self.manual_rx {
            while rx.try_recv().is_ok() {}
        }
    }

    pub(super) async fn wait(&mut self) {
        if self.next_wake > Instant::now() {
            ycoding_core::exec::sleep_until(self.next_wake).await;
        }
        let mut net = std::pin::pin!(self.net.wait().fuse());
        let mut power = std::pin::pin!(
            async {
                if let Some(power) = &self.power {
                    power.wait().await
                } else {
                    pending().await
                }
            }
            .fuse()
        );
        let mut manual = std::pin::pin!(
            async {
                if let Some(rx) = &self.manual_rx {
                    if rx.recv().await.is_err() {
                        pending::<()>().await;
                    }
                } else {
                    pending::<()>().await;
                }
            }
            .fuse()
        );
        futures_util::select_biased! {
            _ = manual => {}
            _ = power => {}
            _ = net => {}
        }
        self.next_wake = Instant::now() + Duration::from_millis(500);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jitter_duration_stays_within_quarter_above_base() {
        assert_eq!(jitter_duration(Duration::ZERO, 9999), Duration::ZERO);
        let base = Duration::from_secs(4);
        let min = jitter_duration(base, 0);
        let max = jitter_duration(base, 10_000);
        assert_eq!(min, base);
        assert_eq!(max, base + Duration::from_secs(1));
        let mid = jitter_duration(base, 5_000);
        assert!(mid >= base && mid <= max);
    }

    #[test]
    fn detect_jump_from_distinguishes_sleep_from_normal_elapsed_time() {
        let wall0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let mono0 = Instant::now();
        assert_eq!(
            detect_jump_from(
                wall0,
                mono0,
                wall0 + Duration::from_secs(1),
                mono0 + Duration::from_millis(500),
            ),
            None
        );
        let jump = detect_jump_from(
            wall0,
            mono0,
            wall0 + Duration::from_secs(30),
            mono0 + Duration::from_secs(1),
        );
        assert_eq!(jump, Some(Duration::from_secs(29)));
    }

    #[compio::test]
    async fn network_bursts_do_not_spin_the_reconnect_supervisor() {
        let (mut monitor, tx) = WakeMonitor::for_test();
        tx.try_send(()).unwrap();
        monitor.wait().await;
        tx.try_send(()).unwrap();
        assert!(monitor.wait().now_or_never().is_none());
        ycoding_core::exec::timeout(Duration::from_secs(1), monitor.wait())
            .await
            .expect("a later route change still wakes the supervisor");
    }

    #[compio::test]
    async fn wake_monitor_drains_stale_events_and_wakes_on_fresh_signal() {
        let (mut monitor, tx) = WakeMonitor::for_test();
        tx.try_send(()).unwrap();
        monitor.drain_pending();
        assert!(monitor.wait().now_or_never().is_none());
        tx.try_send(()).unwrap();
        monitor.wait().await;
    }
}
