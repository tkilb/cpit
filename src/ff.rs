//! Off-hot-path Force Feedback & Haptics router and Linux worker thread (v2).
//!
//! Architecture:
//! - Virtual `uinput` devices (`CPit V-Joystick` / `CPit V-Gamepad`) are created with
//!   `ff_effects_max = DEFAULT_FF_EFFECTS_MAX` whenever the active profile designates
//!   a physical `ff_target: true` device.
//! - A dedicated background thread (`cpit-ff`) polls duplicated FDs (`F_DUPFD_CLOEXEC`)
//!   of the active FF-enabled virtual devices for `EV_UINPUT` (`UI_FF_UPLOAD`,
//!   `UI_FF_ERASE`) and `EV_FF` (play/stop, `FF_GAIN`, `FF_AUTOCENTER`), translating
//!   virtual effect IDs to physical effect IDs and forwarding `EVIOCSFF` / `EVIOCRMFF` /
//!   `EV_FF` writes to the physical `ff_target` device.
//! - Because USB FF ioctls can block for milliseconds, keeping all FF handling on this
//!   dedicated thread guarantees the single-threaded input `epoll` loop is never stalled.
//! - Every `UI_BEGIN_FF_UPLOAD` / `UI_BEGIN_FF_ERASE` is unconditionally paired with
//!   `UI_END_FF_UPLOAD` / `UI_END_FF_ERASE` so games can never hang on an ioctl, and
//!   all uploaded physical effects are stopped and erased on profile switch, `release`,
//!   hotplug disconnect, or daemon shutdown.

#![allow(unsafe_code)]

use std::collections::BTreeMap;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use crate::event_codes::EV_FF;
use crate::types::VirtualDeviceKind;

/// Default number of simultaneous FF effects advertised by FF-enabled virtual devices.
pub const DEFAULT_FF_EFFECTS_MAX: u32 = 16;

pub const EV_UINPUT: u16 = 0x0101;
pub const UI_FF_UPLOAD: u16 = 1;
pub const UI_FF_ERASE: u16 = 2;
pub const FF_GAIN: u16 = 0x60;
pub const FF_AUTOCENTER: u16 = 0x61;

const IOC_WRITE: libc::c_ulong = 1;
const IOC_READ: libc::c_ulong = 2;
const IOC_READ_WRITE: libc::c_ulong = IOC_READ | IOC_WRITE;

const fn ioc(dir: libc::c_ulong, ty: u8, nr: u8, size: usize) -> libc::c_ulong {
    (dir << 30)
        | ((size as libc::c_ulong) << 16)
        | ((ty as libc::c_ulong) << 8)
        | (nr as libc::c_ulong)
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct FfTrigger {
    pub button: u16,
    pub interval: u16,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct FfReplay {
    pub length: u16,
    pub delay: u16,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct FfEnvelope {
    pub attack_length: u16,
    pub attack_level: u16,
    pub fade_length: u16,
    pub fade_level: u16,
}

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct FfPeriodicEffect {
    pub waveform: u16,
    pub period: u16,
    pub magnitude: i16,
    pub offset: i16,
    pub phase: u16,
    pub envelope: FfEnvelope,
    pub custom_len: u32,
    pub custom_data: *mut i16,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub union FfEffectUnion {
    pub periodic: FfPeriodicEffect,
    pub raw: [u8; 32],
}

impl Default for FfEffectUnion {
    fn default() -> Self {
        Self { raw: [0u8; 32] }
    }
}

/// Exact Linux `<linux/input.h>` `struct ff_effect` ABI.
#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct FfEffect {
    pub effect_type: u16,
    pub id: i16,
    pub direction: u16,
    pub trigger: FfTrigger,
    pub replay: FfReplay,
    pub u: FfEffectUnion,
}

impl core::fmt::Debug for FfEffect {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FfEffect")
            .field("effect_type", &self.effect_type)
            .field("id", &self.id)
            .field("direction", &self.direction)
            .field("trigger", &self.trigger)
            .field("replay", &self.replay)
            .finish()
    }
}

/// Exact Linux `<linux/uinput.h>` `struct uinput_ff_upload` ABI.
#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct UinputFfUpload {
    pub request_id: u32,
    pub retval: i32,
    pub effect: FfEffect,
    pub old: FfEffect,
}

/// Exact Linux `<linux/uinput.h>` `struct uinput_ff_erase` ABI.
#[repr(C)]
#[derive(Copy, Clone, Default, Debug)]
pub struct UinputFfErase {
    pub request_id: u32,
    pub retval: i32,
    pub effect_id: u32,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(core::mem::size_of::<FfEffect>() == 48);
    assert!(core::mem::size_of::<UinputFfUpload>() == 104);
    assert!(core::mem::size_of::<UinputFfErase>() == 12);
};

const EVIOCSFF: libc::c_ulong = ioc(IOC_WRITE, b'E', 0x80, core::mem::size_of::<FfEffect>());
const EVIOCRMFF: libc::c_ulong = ioc(IOC_WRITE, b'E', 0x81, core::mem::size_of::<libc::c_int>());
const UI_BEGIN_FF_UPLOAD: libc::c_ulong = ioc(
    IOC_READ_WRITE,
    b'U',
    200,
    core::mem::size_of::<UinputFfUpload>(),
);
const UI_END_FF_UPLOAD: libc::c_ulong =
    ioc(IOC_WRITE, b'U', 201, core::mem::size_of::<UinputFfUpload>());
const UI_BEGIN_FF_ERASE: libc::c_ulong = ioc(
    IOC_READ_WRITE,
    b'U',
    202,
    core::mem::size_of::<UinputFfErase>(),
);
const UI_END_FF_ERASE: libc::c_ulong =
    ioc(IOC_WRITE, b'U', 203, core::mem::size_of::<UinputFfErase>());

/// Physical Force Feedback sink abstraction (testable without real FF hardware).
pub trait FfTarget {
    /// Uploads or updates `effect` via `EVIOCSFF` and returns the assigned physical effect ID.
    fn upload_effect(&mut self, effect: &mut FfEffect) -> io::Result<i16>;

    /// Erases a physical effect slot via `EVIOCRMFF`.
    fn erase_effect(&mut self, phys_id: i16) -> io::Result<()>;

    /// Writes an `EV_FF` event (play/stop by physical effect ID, `FF_GAIN`, or `FF_AUTOCENTER`).
    fn write_ff_event(&mut self, code: u16, value: i32) -> io::Result<()>;
}

/// Real Linux physical `evdev` Force Feedback sink backed by a duplicated `O_RDWR` FD.
pub struct LinuxFfTarget {
    fd: OwnedFd,
}

impl LinuxFfTarget {
    pub fn new(fd: OwnedFd) -> Self {
        Self { fd }
    }
}

impl FfTarget for LinuxFfTarget {
    fn upload_effect(&mut self, effect: &mut FfEffect) -> io::Result<i16> {
        // SAFETY: `EVIOCSFF` reads/writes `FfEffect` on a valid `O_RDWR` evdev FD.
        let rc = unsafe {
            libc::ioctl(
                self.fd.as_raw_fd(),
                EVIOCSFF as libc::Ioctl,
                effect as *mut FfEffect,
            )
        };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(effect.id)
    }

    fn erase_effect(&mut self, phys_id: i16) -> io::Result<()> {
        // SAFETY: `EVIOCRMFF` takes the effect ID integer by value on a valid evdev FD.
        let rc = unsafe {
            libc::ioctl(
                self.fd.as_raw_fd(),
                EVIOCRMFF as libc::Ioctl,
                libc::c_int::from(phys_id),
            )
        };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn write_ff_event(&mut self, code: u16, value: i32) -> io::Result<()> {
        let ev = libc::input_event {
            time: libc::timeval {
                tv_sec: 0,
                tv_usec: 0,
            },
            type_: EV_FF,
            code,
            value,
        };
        // SAFETY: writing a valid `libc::input_event` to an `O_RDWR` evdev FD.
        let rc = unsafe {
            libc::write(
                self.fd.as_raw_fd(),
                (&ev as *const libc::input_event).cast::<libc::c_void>(),
                core::mem::size_of::<libc::input_event>(),
            )
        };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// Stateful Force Feedback effect router translating virtual effect IDs to physical IDs.
pub struct FfRouter<T: FfTarget> {
    target: Option<T>,
    id_map: BTreeMap<(VirtualDeviceKind, i16), i16>,
}

impl<T: FfTarget> Default for FfRouter<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: FfTarget> FfRouter<T> {
    pub fn new() -> Self {
        Self {
            target: None,
            id_map: BTreeMap::new(),
        }
    }

    /// Replaces the physical FF target, stopping and erasing any active effects on the old target first.
    pub fn set_target(&mut self, next: Option<T>) {
        self.clear_all();
        self.target = next;
    }

    /// Returns the number of currently mapped virtual -> physical effects.
    pub fn active_effect_count(&self) -> usize {
        self.id_map.len()
    }

    /// Handles a `UI_FF_UPLOAD` request from virtual device `kind`.
    /// Returns `Ok(phys_id)` or `Err(-errno)` to place in `uinput_ff_upload.retval`.
    pub fn handle_upload(
        &mut self,
        kind: VirtualDeviceKind,
        mut effect: FfEffect,
    ) -> Result<i16, i32> {
        let Some(ref mut target) = self.target else {
            return Err(-libc::ENODEV);
        };

        let virt_id = effect.id;
        effect.id = self.id_map.get(&(kind, virt_id)).copied().unwrap_or(-1);

        match target.upload_effect(&mut effect) {
            Ok(phys_id) => {
                self.id_map.insert((kind, virt_id), phys_id);
                Ok(phys_id)
            }
            Err(e) => Err(-e.raw_os_error().unwrap_or(libc::EIO)),
        }
    }

    /// Handles a `UI_FF_ERASE` request from virtual device `kind`.
    /// Returns `Ok(())` or `Err(-errno)` to place in `uinput_ff_erase.retval`.
    pub fn handle_erase(&mut self, kind: VirtualDeviceKind, virt_id: i16) -> Result<(), i32> {
        let Some(phys_id) = self.id_map.remove(&(kind, virt_id)) else {
            return Ok(());
        };
        let Some(ref mut target) = self.target else {
            return Ok(());
        };
        target
            .erase_effect(phys_id)
            .map_err(|e| -e.raw_os_error().unwrap_or(libc::EIO))
    }

    /// Handles an `EV_FF` event from virtual device `kind`.
    pub fn handle_ff_event(&mut self, kind: VirtualDeviceKind, code: u16, value: i32) {
        let Some(ref mut target) = self.target else {
            return;
        };
        if code == FF_GAIN || code == FF_AUTOCENTER {
            let _ = target.write_ff_event(code, value);
            return;
        }
        if let Some(&phys_id) = self.id_map.get(&(kind, code as i16)) {
            let _ = target.write_ff_event(phys_id as u16, value);
        }
    }

    /// Stops and erases every active effect on the current physical target.
    pub fn clear_all(&mut self) {
        let entries: Vec<((VirtualDeviceKind, i16), i16)> =
            core::mem::take(&mut self.id_map).into_iter().collect();
        if let Some(ref mut target) = self.target {
            for (_, phys_id) in entries {
                let _ = target.write_ff_event(phys_id as u16, 0);
                let _ = target.erase_effect(phys_id);
            }
        }
    }
}

/// Duplicates a file descriptor with `FD_CLOEXEC` for safe ownership transfer to the FF worker.
pub fn dup_fd_cloexec(fd: RawFd) -> io::Result<OwnedFd> {
    // SAFETY: `F_DUPFD_CLOEXEC` duplicates an open FD with close-on-exec set.
    let dup = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if dup < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `dup` is a valid newly-created FD.
    Ok(unsafe { OwnedFd::from_raw_fd(dup) })
}

enum FfCommand {
    UpdateRoutes {
        vdevs: Vec<(VirtualDeviceKind, OwnedFd)>,
        phys: Option<OwnedFd>,
    },
    Shutdown,
}

/// Cold-path handle owned by `run_daemon` to manage the off-hot-path FF worker thread.
pub struct FfController {
    tx: mpsc::Sender<FfCommand>,
    wake_fd: OwnedFd,
    worker: Option<JoinHandle<()>>,
}

impl FfController {
    /// Updates the set of FF-enabled virtual devices and the physical `ff_target` FD.
    pub fn update_routes(&self, vdevs: Vec<(VirtualDeviceKind, OwnedFd)>, phys: Option<OwnedFd>) {
        let _ = self.tx.send(FfCommand::UpdateRoutes { vdevs, phys });
        signal_eventfd(&self.wake_fd);
    }

    /// Stops the FF worker thread and erases any active physical FF effects.
    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        if let Some(handle) = self.worker.take() {
            let _ = self.tx.send(FfCommand::Shutdown);
            signal_eventfd(&self.wake_fd);
            let _ = handle.join();
        }
    }
}

impl Drop for FfController {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

/// Spawns the dedicated off-hot-path Force Feedback worker thread (`cpit-ff`).
pub fn spawn_ff_worker() -> io::Result<FfController> {
    // SAFETY: `eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC)` creates a new eventfd or returns -1.
    let raw = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a valid newly-created FD.
    let worker_wake_fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let ctrl_wake_fd = dup_fd_cloexec(worker_wake_fd.as_raw_fd())?;

    let (tx, rx) = mpsc::channel();
    let handle = thread::Builder::new()
        .name("cpit-ff".to_string())
        .spawn(move || run_ff_worker(worker_wake_fd, rx))?;

    Ok(FfController {
        tx,
        wake_fd: ctrl_wake_fd,
        worker: Some(handle),
    })
}

fn signal_eventfd(fd: &OwnedFd) {
    let val: u64 = 1;
    // SAFETY: writing an 8-byte `u64` to a valid non-blocking eventfd.
    let _ = unsafe {
        libc::write(
            fd.as_raw_fd(),
            (&val as *const u64).cast::<libc::c_void>(),
            core::mem::size_of::<u64>(),
        )
    };
}

fn drain_eventfd(fd: &OwnedFd) {
    let mut val: u64 = 0;
    // SAFETY: reading an 8-byte `u64` from a valid non-blocking eventfd.
    let _ = unsafe {
        libc::read(
            fd.as_raw_fd(),
            (&mut val as *mut u64).cast::<libc::c_void>(),
            core::mem::size_of::<u64>(),
        )
    };
}

fn run_ff_worker(wake_fd: OwnedFd, rx: mpsc::Receiver<FfCommand>) {
    let mut router: FfRouter<LinuxFfTarget> = FfRouter::new();
    let mut vdevs: Vec<(VirtualDeviceKind, OwnedFd)> = Vec::new();
    let mut pollfds: Vec<libc::pollfd> = Vec::new();
    let mut running = true;

    while running {
        pollfds.clear();
        pollfds.push(libc::pollfd {
            fd: wake_fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        });
        for (_, fd) in &vdevs {
            pollfds.push(libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
        }

        // SAFETY: `pollfds` is a valid mutable slice of `libc::pollfd`.
        let rc = unsafe { libc::poll(pollfds.as_mut_ptr(), pollfds.len() as libc::nfds_t, -1) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }

        if (pollfds[0].revents & libc::POLLIN) != 0 {
            drain_eventfd(&wake_fd);
            loop {
                match rx.try_recv() {
                    Ok(FfCommand::UpdateRoutes {
                        vdevs: next_vdevs,
                        phys,
                    }) => {
                        router.set_target(phys.map(LinuxFfTarget::new));
                        vdevs = next_vdevs;
                    }
                    Ok(FfCommand::Shutdown) | Err(mpsc::TryRecvError::Disconnected) => {
                        running = false;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            if !running {
                break;
            }
            // Re-build pollfds on next iteration if routes changed.
            continue;
        }

        let mut dead_indices: Vec<usize> = Vec::new();
        for (idx, (kind, fd)) in vdevs.iter().enumerate() {
            let revents = pollfds[idx + 1].revents;
            if (revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
                dead_indices.push(idx);
                continue;
            }
            if (revents & libc::POLLIN) != 0 {
                drain_uinput_ff_events(*kind, fd.as_raw_fd(), &mut router);
            }
        }
        for idx in dead_indices.into_iter().rev() {
            vdevs.remove(idx);
        }
    }

    router.clear_all();
}

fn drain_uinput_ff_events(
    kind: VirtualDeviceKind,
    uinput_fd: RawFd,
    router: &mut FfRouter<LinuxFfTarget>,
) {
    let mut ev = libc::input_event {
        time: libc::timeval {
            tv_sec: 0,
            tv_usec: 0,
        },
        type_: 0,
        code: 0,
        value: 0,
    };

    loop {
        // SAFETY: reading one `libc::input_event` from a non-blocking uinput FD.
        let n = unsafe {
            libc::read(
                uinput_fd,
                (&mut ev as *mut libc::input_event).cast::<libc::c_void>(),
                core::mem::size_of::<libc::input_event>(),
            )
        };
        if n <= 0 {
            break;
        }
        if (n as usize) < core::mem::size_of::<libc::input_event>() {
            break;
        }

        match ev.type_ {
            EV_UINPUT if ev.code == UI_FF_UPLOAD => {
                let mut upload = UinputFfUpload {
                    request_id: ev.value as u32,
                    ..Default::default()
                };
                // SAFETY: `UI_BEGIN_FF_UPLOAD` populates `upload` on a valid uinput FD.
                let rc = unsafe {
                    libc::ioctl(
                        uinput_fd,
                        UI_BEGIN_FF_UPLOAD as libc::Ioctl,
                        &mut upload as *mut UinputFfUpload,
                    )
                };
                if rc == 0 {
                    upload.retval = match router.handle_upload(kind, upload.effect) {
                        Ok(_) => 0,
                        Err(neg_errno) => neg_errno,
                    };
                    // SAFETY: MUST always complete `UI_END_FF_UPLOAD` after `UI_BEGIN_FF_UPLOAD`
                    // succeeds so the calling game's `EVIOCSFF` ioctl never hangs.
                    unsafe {
                        let _ = libc::ioctl(
                            uinput_fd,
                            UI_END_FF_UPLOAD as libc::Ioctl,
                            &upload as *const UinputFfUpload,
                        );
                    }
                }
            }
            EV_UINPUT if ev.code == UI_FF_ERASE => {
                let mut erase = UinputFfErase {
                    request_id: ev.value as u32,
                    ..Default::default()
                };
                // SAFETY: `UI_BEGIN_FF_ERASE` populates `erase` on a valid uinput FD.
                let rc = unsafe {
                    libc::ioctl(
                        uinput_fd,
                        UI_BEGIN_FF_ERASE as libc::Ioctl,
                        &mut erase as *mut UinputFfErase,
                    )
                };
                if rc == 0 {
                    erase.retval = match router.handle_erase(kind, erase.effect_id as i16) {
                        Ok(()) => 0,
                        Err(neg_errno) => neg_errno,
                    };
                    // SAFETY: MUST always complete `UI_END_FF_ERASE` after `UI_BEGIN_FF_ERASE`.
                    unsafe {
                        let _ = libc::ioctl(
                            uinput_fd,
                            UI_END_FF_ERASE as libc::Ioctl,
                            &erase as *const UinputFfErase,
                        );
                    }
                }
            }
            EV_FF => {
                router.handle_ff_event(kind, ev.code, ev.value);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeFfTarget {
        next_phys_id: i16,
        uploaded: Vec<(i16, u16)>,
        erased: Vec<i16>,
        events: Vec<(u16, i32)>,
    }

    impl FfTarget for FakeFfTarget {
        fn upload_effect(&mut self, effect: &mut FfEffect) -> io::Result<i16> {
            let assigned = if effect.id < 0 {
                let id = self.next_phys_id;
                self.next_phys_id += 1;
                id
            } else {
                effect.id
            };
            effect.id = assigned;
            self.uploaded.push((assigned, effect.effect_type));
            Ok(assigned)
        }

        fn erase_effect(&mut self, phys_id: i16) -> io::Result<()> {
            self.erased.push(phys_id);
            Ok(())
        }

        fn write_ff_event(&mut self, code: u16, value: i32) -> io::Result<()> {
            self.events.push((code, value));
            Ok(())
        }
    }

    #[test]
    fn router_maps_upload_update_play_gain_erase_and_clear_all() {
        let mut router = FfRouter::new();
        let mut target = FakeFfTarget {
            next_phys_id: 10,
            ..Default::default()
        };

        // Upload while no target attached returns -ENODEV without panicking.
        let eff = FfEffect {
            effect_type: 0x50, // FF_RUMBLE
            id: 0,
            ..Default::default()
        };
        assert_eq!(
            router.handle_upload(VirtualDeviceKind::VGamepad, eff),
            Err(-libc::ENODEV)
        );

        // Attach target and upload virtual effect ID 0 -> assigned phys ID 10.
        router.set_target(Some(target));
        assert_eq!(
            router.handle_upload(VirtualDeviceKind::VGamepad, eff),
            Ok(10)
        );
        assert_eq!(router.active_effect_count(), 1);

        // In-place update of virtual effect ID 0 reuses phys ID 10.
        assert_eq!(
            router.handle_upload(VirtualDeviceKind::VGamepad, eff),
            Ok(10)
        );
        assert_eq!(router.active_effect_count(), 1);

        // Play virtual effect 0 -> forwarded to phys ID 10; FF_GAIN passes through directly.
        router.handle_ff_event(VirtualDeviceKind::VGamepad, 0, 1);
        router.handle_ff_event(VirtualDeviceKind::VGamepad, FF_GAIN, 0x8000);
        router.handle_ff_event(VirtualDeviceKind::VGamepad, FF_AUTOCENTER, 0x4000);

        // Upload second effect on VJoystick (virt ID 0 -> phys ID 11).
        assert_eq!(
            router.handle_upload(VirtualDeviceKind::VJoystick, eff),
            Ok(11)
        );
        assert_eq!(router.active_effect_count(), 2);

        // Erase VGamepad virt ID 0 -> erases phys ID 10.
        assert_eq!(router.handle_erase(VirtualDeviceKind::VGamepad, 0), Ok(()));
        assert_eq!(router.active_effect_count(), 1);

        // clear_all stops and erases remaining phys ID 11.
        router.clear_all();
        assert_eq!(router.active_effect_count(), 0);

        target = router.target.take().unwrap();
        assert_eq!(target.uploaded, vec![(10, 0x50), (10, 0x50), (11, 0x50)]);
        assert_eq!(
            target.events,
            vec![(10, 1), (FF_GAIN, 0x8000), (FF_AUTOCENTER, 0x4000), (11, 0)]
        );
        assert_eq!(target.erased, vec![10, 11]);
    }
}
