//! Deterministic in-memory fake I/O harness for hardware-free daemon integration tests.

#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use cpit::config::validate::ConfigError;
use cpit::config::ConfigSet;
use cpit::daemon::state::DaemonBackend;
use cpit::io::traits::{Clock, EvdevSource, OpenMode, PhysicalDeviceInfo, UinputSink};
use cpit::types::{InputEvent, OutputEvent, TimestampNs, VirtualDeviceKind};

#[derive(Default)]
pub struct FakeClock {
    now_ns: TimestampNs,
}

impl FakeClock {
    pub fn new(start_ns: TimestampNs) -> Self {
        Self { now_ns: start_ns }
    }

    pub fn advance_ms(&mut self, ms: u64) -> TimestampNs {
        self.now_ns += ms * 1_000_000;
        self.now_ns
    }
}

impl Clock for FakeClock {
    fn now_ns(&self) -> TimestampNs {
        self.now_ns
    }
}

pub struct FakeEvdevShared {
    pub info: PhysicalDeviceInfo,
    pub abs_ranges: BTreeMap<u16, (i32, i32)>,
    pub queue: VecDeque<InputEvent>,
    pub grabbed: bool,
    pub open_mode: Option<OpenMode>,
    pub open_count: usize,
    pub is_open: bool,
    pub next_read_errno: Option<i32>,
}

impl FakeEvdevShared {
    pub fn new(info: PhysicalDeviceInfo) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            info,
            abs_ranges: BTreeMap::new(),
            queue: VecDeque::new(),
            grabbed: false,
            open_mode: None,
            open_count: 0,
            is_open: false,
            next_read_errno: None,
        }))
    }

    pub fn push(&mut self, ev: InputEvent) {
        self.queue.push_back(ev);
    }
}

pub struct FakeEvdev {
    fd: RawFd,
    shared: Rc<RefCell<FakeEvdevShared>>,
    info: PhysicalDeviceInfo,
}

impl Drop for FakeEvdev {
    fn drop(&mut self) {
        let mut s = self.shared.borrow_mut();
        s.is_open = false;
        s.grabbed = false;
    }
}

impl EvdevSource for FakeEvdev {
    fn raw_fd(&self) -> RawFd {
        self.fd
    }

    fn read_events(&mut self, buf: &mut [InputEvent]) -> io::Result<usize> {
        let mut s = self.shared.borrow_mut();
        if let Some(errno) = s.next_read_errno.take() {
            return Err(io::Error::from_raw_os_error(errno));
        }
        let mut n = 0;
        while n < buf.len() {
            let Some(ev) = s.queue.pop_front() else {
                break;
            };
            buf[n] = ev;
            n += 1;
        }
        Ok(n)
    }

    fn set_grab(&mut self, grab: bool) -> io::Result<()> {
        self.shared.borrow_mut().grabbed = grab;
        Ok(())
    }

    fn is_grabbed(&self) -> bool {
        self.shared.borrow().grabbed
    }

    fn abs_info(&self, axis: u16) -> io::Result<Option<(i32, i32)>> {
        Ok(self.shared.borrow().abs_ranges.get(&axis).copied())
    }

    fn device_info(&self) -> &PhysicalDeviceInfo {
        &self.info
    }
}

pub struct FakeUinput {
    pub creation_id: u64,
    kind: VirtualDeviceKind,
    ff_enabled: bool,
    log: Rc<RefCell<Vec<OutputEvent>>>,
    destroyed_ids: Rc<RefCell<Vec<u64>>>,
}

impl Drop for FakeUinput {
    fn drop(&mut self) {
        self.destroyed_ids.borrow_mut().push(self.creation_id);
    }
}

impl UinputSink for FakeUinput {
    fn kind(&self) -> VirtualDeviceKind {
        self.kind
    }

    fn write_events(&mut self, events: &[OutputEvent]) -> io::Result<()> {
        self.log.borrow_mut().extend_from_slice(events);
        Ok(())
    }

    fn raw_fd(&self) -> RawFd {
        self.creation_id as RawFd
    }

    fn ff_enabled(&self) -> bool {
        self.ff_enabled
    }
}

pub struct FakeBackend {
    pub devices_yaml: Vec<(String, String)>,
    pub profiles_yaml: Vec<(String, String)>,
    pub hardware: BTreeMap<PathBuf, Rc<RefCell<FakeEvdevShared>>>,
    pub output_log: Rc<RefCell<Vec<OutputEvent>>>,
    pub destroyed_vdevice_ids: Rc<RefCell<Vec<u64>>>,
    pub fail_uinput_kind: Option<VirtualDeviceKind>,
    next_fd: RawFd,
    next_vdev_id: u64,
}

impl FakeBackend {
    pub fn new(devices_yaml: Vec<(&str, &str)>, profiles_yaml: Vec<(&str, &str)>) -> Self {
        Self {
            devices_yaml: devices_yaml
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            profiles_yaml: profiles_yaml
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            hardware: BTreeMap::new(),
            output_log: Rc::new(RefCell::new(Vec::new())),
            destroyed_vdevice_ids: Rc::new(RefCell::new(Vec::new())),
            fail_uinput_kind: None,
            next_fd: 100,
            next_vdev_id: 1,
        }
    }

    pub fn add_hardware(&mut self, dev: Rc<RefCell<FakeEvdevShared>>) {
        let path = dev.borrow().info.path.clone();
        self.hardware.insert(path, dev);
    }

    pub fn hardware_infos(&self) -> Vec<PhysicalDeviceInfo> {
        self.hardware
            .values()
            .map(|h| h.borrow().info.clone())
            .collect()
    }

    pub fn take_outputs(&self) -> Vec<OutputEvent> {
        self.output_log.borrow_mut().drain(..).collect()
    }
}

impl DaemonBackend for FakeBackend {
    type Evdev = FakeEvdev;
    type Uinput = FakeUinput;

    fn open_evdev(&mut self, path: &Path, mode: OpenMode, grab: bool) -> io::Result<Self::Evdev> {
        let shared = self
            .hardware
            .get(path)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "fake device not found"))?;
        let info = {
            let mut s = shared.borrow_mut();
            s.open_mode = Some(mode);
            s.grabbed = grab;
            s.is_open = true;
            s.open_count += 1;
            s.info.clone()
        };
        let fd = self.next_fd;
        self.next_fd += 1;
        Ok(FakeEvdev { fd, shared, info })
    }

    fn create_uinput(
        &mut self,
        kind: VirtualDeviceKind,
        ff_effects_max: u32,
    ) -> io::Result<Self::Uinput> {
        if self.fail_uinput_kind == Some(kind) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("injected uinput failure for {kind:?}"),
            ));
        }
        let creation_id = self.next_vdev_id;
        self.next_vdev_id += 1;
        Ok(FakeUinput {
            creation_id,
            kind,
            ff_enabled: ff_effects_max > 0,
            log: Rc::clone(&self.output_log),
            destroyed_ids: Rc::clone(&self.destroyed_vdevice_ids),
        })
    }

    fn load_config(&mut self) -> Result<ConfigSet, ConfigError> {
        let devs: Vec<(&str, &str)> = self
            .devices_yaml
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let profs: Vec<(&str, &str)> = self
            .profiles_yaml
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        ConfigSet::load_from_sources(&devs, &profs)
    }
}
