//! Switch half: the version and site checks, the one inline hook on the
//! waiting area's frame (on another plugin's hook there if it finds one, see
//! `chain`) that gives a character-select lobby the rematch count while the
//! waiting area is up and puts the native count back at its exit, and the
//! install line. The hook runs on the game's main thread, allocates nothing and
//! starts no thread; the diagnostic build formats events into a static ring
//! that a writer thread appends to `events.log`.

use crate::chain::{self, hook::Outcome, Entry};
use crate::hold::{self, Gate, Tick};
use crate::model::{self, Kind, Line, Site};
use crate::ready_leave;
use core::fmt::Write as _;
use skyline::hooks::{getRegionAddress, InlineCtx, Region};
use skyline::nn;
use std::alloc::{GlobalAlloc, Layout, System};
use core::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const DATA_DIR: &str = "sd:/ultimate/quickplay-cancel-fix";
const OPEN_WRITE_APPEND: i32 = 2 | 4;

/// Counts calls into the heap. Nothing in the plugin is meant to make one.
struct CountingAllocator;
static HEAP_ALLOCATIONS: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        HEAP_ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        System.alloc(layout)
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        HEAP_ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        System.alloc_zeroed(layout)
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        HEAP_ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        System.realloc(ptr, layout, size)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

static TEXT_BASE: AtomicU64 = AtomicU64::new(0);
static READY_LEAVE_INSTALLED: AtomicBool = AtomicBool::new(false);

fn tick() -> u64 {
    unsafe { nn::os::GetSystemTick() as u64 }
}

fn base() -> u64 {
    TEXT_BASE.load(Ordering::Relaxed)
}

unsafe fn read_u8(address: u64) -> u8 {
    (address as *const u8).read()
}

unsafe fn read_u32(address: u64) -> u32 {
    (address as *const u32).read_unaligned()
}

unsafe fn read_u64(address: u64) -> u64 {
    (address as *const u64).read_unaligned()
}

/// The pointer stored at `address`, if `address` and it are non-null.
unsafe fn ptr(address: u64) -> Option<u64> {
    if address == 0 {
        return None;
    }
    Some(read_u64(address)).filter(|p| *p != 0)
}

/// The online service, as the waiting area loads it.
unsafe fn service() -> Option<u64> {
    ptr(base() + model::SERVICE as u64)
        .and_then(|holder| ptr(holder + 8))
        .and_then(|inner| ptr(inner + model::SERVICE_SLOT as u64))
}

/// This console's station in its room (`.16f6340` on its own member ID).
unsafe fn own_station(svc: u64) -> u8 {
    let mut records = [0u64; model::STATIONS];
    for (station, record) in records.iter_mut().enumerate() {
        *record = read_u64(svc + (model::SVC_STATIONS + station * model::STATION_STRIDE) as u64);
    }
    model::station_of(&records, read_u64(svc + model::SVC_MY_ID as u64))
}

/// The stations of the room's slots.
unsafe fn slot_stations() -> [u8; model::SLOTS] {
    let mut stations = [model::NO_STATION; model::SLOTS];
    for (slot, station) in stations.iter_mut().enumerate() {
        *station = read_u8(base() + (model::SLOT_STATION + slot * model::SLOT_STRIDE) as u64);
    }
    stations
}

/// The stations in the lobby's member table.
unsafe fn member_stations() -> [u8; model::SLOTS] {
    let mut stations = [model::NO_STATION; model::SLOTS];
    for (slot, station) in stations.iter_mut().enumerate() {
        *station = read_u8(base() + (model::MEMBER_TABLE + slot * model::MEMBER_STRIDE + model::MEMBER_STATION) as u64);
    }
    stations
}

/// This console's slot in its lobby (`model::own_slot_in`).
unsafe fn own_slot(svc: u64) -> Option<usize> {
    model::own_slot_in(&member_stations(), &slot_stations(), own_station(svc))
}

/// The slot whose count the plugin raised and has not put back (`NONE`: none).
/// Only the waiting-area hook, on the game's main thread, touches it.
static RAISED: AtomicU64 = AtomicU64::new(NONE);
const NONE: u64 = u64::MAX;

/// The joiner's ready hold. Only the hooks touch it, all on the game's main
/// thread; `BUSY` turns a re-entry (none is expected) into a no-op.
struct Shared(UnsafeCell<Gate>);
// SAFETY: accessed only inside `with_gate`, which `BUSY` makes exclusive.
unsafe impl Sync for Shared {}
static GATE: Shared = Shared(UnsafeCell::new(Gate::new(hold::DEFAULT_HOLD)));
static BUSY: AtomicBool = AtomicBool::new(false);

fn with_gate<R>(f: impl FnOnce(&mut Gate) -> R) -> Option<R> {
    if BUSY
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        return None;
    }
    // SAFETY: `BUSY` is held.
    let result = f(unsafe { &mut *GATE.0.get() });
    BUSY.store(false, Ordering::Release);
    Some(result)
}

unsafe fn game<F: Copy>(offset: usize) -> F {
    let code = (base() as usize + offset) as *const ();
    core::mem::transmute_copy(&code)
}

#[cfg(feature = "diag")]
fn note(note: Option<hold::Note>, detail: u64) {
    if let Some(note) = note {
        diag::push(format_args!("diag {note:?} detail={detail:#x}"));
    }
}

#[cfg(not(feature = "diag"))]
fn note(_: Option<hold::Note>, _: u64) {}

/// The waiting area's ready report (`hold::READY`): x0 = the service, w1 = the
/// state. As the joiner of a Quickplay room, 6 is reported instead of 7.
unsafe extern "C" fn ready_report(ctx: &mut InlineCtx) {
    let state = ctx.registers[1].w();
    if state != hold::READY_STATE {
        return;
    }
    let svc = ctx.registers[0].x();
    if svc == 0 {
        return;
    }
    let role = hold::role(
        read_u64(svc + model::SVC_MY_ID as u64),
        read_u64(svc + hold::SVC_HOST_ID as u64),
    );
    let mode = read_u32(base() + model::MODE as u64);
    // The hold is read from the config for each joined Quickplay match, so a change applies to the next one.
    let limit = (role == hold::Role::Joiner && model::quickplay_room(mode)).then(read_hold);
    if let Some((report, result)) = with_gate(|gate| {
        if let Some(limit) = limit {
            gate.set_limit(limit);
        }
        gate.ready(state, role, mode)
    }) {
        if report != state {
            ctx.registers[1].set_w(report);
        }
        note(result, u64::from(report));
    }
}

/// While holding, a waiting-area frame (x19 = the PracticeScene context):
/// counts it when the waiting menu could open (PracticeScene's own gate,
/// `hold::MENU_GATE`) and ends the hold with the game's own setter.
unsafe fn hold_frame(context: u64) {
    if !with_gate(|gate| gate.holding()).unwrap_or(false) {
        return;
    }
    let Some(svc) = service() else {
        return;
    };
    let round_started = read_u32(svc + hold::SVC_ROUND_MASK as u64) != 0;
    let input_free: extern "C" fn() -> u32 = game(hold::INPUT_FREE_OFFSET);
    let input_free = context != 0
        && input_free() & 1 != 0
        && hold::practice_has_focus(
            read_u64(context + hold::PRACTICE_FOCUS as u64),
            read_u64(base() + hold::MENU_FOCUS as u64),
        );
    let Some((step, result)) = with_gate(|gate| gate.tick(round_started, input_free)) else {
        return;
    };
    match step {
        Tick::Release => {
            let set_state: extern "C" fn(u64, u32) -> u32 = game(hold::SET_STATE_OFFSET);
            let reported = set_state(svc, hold::READY_STATE) & 1;
            note(result, u64::from(reported));
        }
        _ => note(result, 0),
    }
}

/// The authoritative own report is stored in the native station record on
/// the direct transport (.168dc34), or in the local room slot (.168e030).
unsafe fn own_reported_ready(svc: u64) -> bool {
    let station = usize::from(own_station(svc));
    let station_ready = station < model::STATIONS
        && read_u32(svc + (ready_leave::SVC_STATION_STATE + station * model::STATION_STRIDE) as u64)
            == hold::READY_STATE;
    station_ready || own_slot(svc).is_some_and(|slot| {
        let state = ready_leave::SVC_LOCAL_SLOT_STATE + slot * ready_leave::SVC_LOCAL_SLOT_STRIDE;
        read_u32(svc + state as u64) == hold::READY_STATE
    })
}

unsafe fn ready_pending(svc: u64) -> bool {
    let mode = read_u32(base() + model::MODE as u64);
    let ack = read_u32(svc + hold::SVC_ROUND_MASK as u64);
    let completed = read_u8(svc + ready_leave::SVC_ROUND_COMPLETE) != 0;
    let local_ready = model::quickplay_room(mode) && ack != 0 && !completed && own_reported_ready(svc);
    ready_leave::ready_pending(mode, local_ready, ack, completed)
}

/// Native inline input callable used by the waiting scene. The storage
/// address in the final member identifies the inline destructor variant.
#[repr(C)]
struct PlusPredicate {
    table: u64,
    mask: u32,
    storage: [u8; 20],
    inline: *mut PlusPredicate,
}

unsafe extern "C" fn pending_input(ctx: &mut InlineCtx) {
    if !READY_LEAVE_INSTALLED.load(Ordering::Relaxed) {
        return;
    }
    let svc = ctx.registers[9].x();
    let waiting = ctx.registers[19].x();
    if !ready_pending(svc) || read_u8(waiting + ready_leave::WAIT_PAUSE_ENABLED) == 0 {
        return;
    }
    let input_free: extern "C" fn() -> u32 = game(hold::INPUT_FREE_OFFSET);
    if input_free() & 1 == 0 {
        return;
    }
    // The waiting scene checks this separate blocker just before Plus.
    if let Some(holder) = ptr(base() + ready_leave::INPUT_BLOCKER) {
        let Some(state) = ptr(holder + 8) else { return };
        if read_u32(state + 0x98) != 0 {
            return;
        }
    }
    let mut predicate = PlusPredicate {
        table: base() + ready_leave::PLUS_PREDICATE as u64,
        mask: ready_leave::PLUS_MASK,
        storage: [0; 20],
        inline: core::ptr::null_mut(),
    };
    predicate.inline = &mut predicate;
    let controller = (waiting + ready_leave::WAIT_CONTROLLER) as *mut i32;
    let mut port = -1;
    let plus: extern "C" fn(*mut i32, &mut i32, *mut PlusPredicate, u32) -> u32 =
        game(ready_leave::QUERY_PLUS.offset);
    if plus(controller, &mut port, &mut predicate, 0) & 1 == 0 {
        return;
    }
    let inhibited: extern "C" fn() -> u32 = game(ready_leave::INPUT_INHIBIT.offset);
    if inhibited() & 1 != 0 {
        return;
    }
    // A successful controller lookup has already initialized the pad table.
    let Some(port) = ready_leave::menu_port(controller.read(), port, |index| {
        let pad = base() + ready_leave::PAD_RECORDS + index as u64 * ready_leave::PAD_STRIDE;
        (read_u8(pad), read_u8(pad + ready_leave::PAD_ACTIVE))
    }) else {
        return;
    };
    ((waiting + ready_leave::WAIT_MENU_CONTROLLER) as *mut i32).write(port);
    let open: extern "C" fn(u64) = game(ready_leave::OPEN_MENU.offset);
    open(waiting);
}

/// Keep the native command enabled through the waiting-to-pending transition.
/// Other callers of the command renderer retain their original behavior.
unsafe extern "C" fn pending_command(ctx: &mut InlineCtx) {
    if READY_LEAVE_INSTALLED.load(Ordering::Relaxed)
        && read_u64(ctx.registers[29].x() + 8) == base() + ready_leave::PENDING_COMMAND_CALLER
        && service().is_some_and(|svc| ready_pending(svc))
    {
        let previously_enabled = read_u8(ctx.registers[8].x() + 88) & 1;
        let command = ctx.registers[9].w() | u32::from(previously_enabled);
        ctx.registers[9].set_w(command);
    }
}

unsafe fn menu_round_pending() -> bool {
    READY_LEAVE_INSTALLED.load(Ordering::Relaxed) && service().is_some_and(|svc| ready_pending(svc))
}

/// A joiner's menu tick requests the transition as soon as it sees the ACK.
unsafe extern "C" fn pending_menu(ctx: &mut InlineCtx) {
    if ctx.registers[8].w() != 0 && menu_round_pending() {
        ctx.registers[8].set_w(0);
    }
}

/// The owner's menu tick uses the all-READY verdict to schedule a round.
/// An existing handshake already owns this round until it completes.
unsafe extern "C" fn pending_host_menu(ctx: &mut InlineCtx) {
    if ctx.registers[0].w() & 1 != 0 && menu_round_pending() {
        ctx.registers[0].set_w(0);
    }
}

/// PracticeScene's leave state on its first frame (`hold::LEAVE`): Leave
/// Battle was confirmed, so a hold ends.
unsafe extern "C" fn leave_confirmed(_: &mut InlineCtx) {
    let result = with_gate(|gate| gate.leave()).flatten();
    note(result, 0);

    if let Some(svc) = service().filter(|&svc| {
        READY_LEAVE_INSTALLED.load(Ordering::Relaxed) && ready_pending(svc)
    }) {
        // Cancel the outstanding native handshake before the stock
        // PracticeScene leave validates the round state and disconnects.
        let reset: extern "C" fn(u64, u32) -> u32 = game(ready_leave::RESET_PENDING.offset);
        let _ = reset(svc, 1);
    }
}

/// `config.ini` beside the log: the hold (`hold::hold_from_config`); the
/// default when the file is absent.
fn read_hold() -> u32 {
    let mut text = [0u8; 512];
    let mut file = path(format_args!("{DATA_DIR}/config.ini"));
    let Some(name) = file.with_nul() else {
        return hold::DEFAULT_HOLD;
    };
    let mut handle = nn::fs::FileHandle { handle: 0 };
    let mut read = 0u64;
    unsafe {
        if nn::fs::OpenFile(&mut handle, name.as_ptr(), 1) != 0 {
            return hold::DEFAULT_HOLD;
        }
        let ok = nn::fs::ReadFile1(&mut read, handle, 0, text.as_mut_ptr(), text.len() as u64) == 0;
        nn::fs::CloseFile(handle);
        if !ok {
            return hold::DEFAULT_HOLD;
        }
    }
    hold::hold_from_config(&text[..(read as usize).min(text.len())])
}

unsafe fn slot_counts() -> [u32; model::SLOTS] {
    core::array::from_fn(|slot| read_u32(base() + (model::SLOT_COUNT + slot * model::SLOT_STRIDE) as u64))
}

/// A frame of the waiting area (`model::WAIT`): in a Quickplay lobby entered
/// from the character select, this console's slot takes the count a rematch
/// lobby has while the waiting area is up, and gets its native count back on
/// the frame PracticeScene requests its exit (`model::frame`). Every other
/// frame reads a few words and returns.
unsafe extern "C" fn wait_frame(ctx: &mut InlineCtx) {
    let raised = match RAISED.load(Ordering::Relaxed) {
        NONE => None,
        slot => Some(slot as usize).filter(|s| *s < model::SLOTS),
    };
    let mode = read_u32(base() + model::MODE as u64);
    if raised.is_none() && !model::quickplay_room(mode) {
        return;
    }
    let context = ctx.registers[model::WAIT_CONTEXT_REGISTER].x();
    hold_frame(context);
    let exiting = context != 0 && read_u8(context + model::PRACTICE_EXIT as u64) != 0;
    let own = match service() {
        Some(svc) => own_slot(svc),
        None => None,
    };
    let counts = slot_counts();
    let (next, write) = model::frame(raised, mode, own, &counts, exiting);
    RAISED.store(next.map_or(NONE, |slot| slot as u64), Ordering::Relaxed);
    if let Some((slot, after)) = write {
        let count = (base() + (model::SLOT_COUNT + slot * model::SLOT_STRIDE) as u64) as *mut u32;
        count.write(after);
        #[cfg(feature = "diag")]
        diag::push(format_args!("diag slot={slot} count={}->{after} exiting={exiting}", counts[slot]));
    }
}

/// What the member pass's count load reads for an opponent the console hasn't
/// played yet (`model::shown`); the stored count is not touched.
static SHOWN: u32 = model::REMATCH_COUNT;

/// The member pass's count load (`model::GATE`), before `ldr w8, [x8, x9]`
/// with x9 = `GATE_COUNT_OFFSET`: for an opponent's slot of a Quickplay lobby
/// whose stored count is below 2, x8 is pointed so that this one load reads
/// `SHOWN` (the opponent's name instead of "???"). Every other call reads a
/// word or two and returns.
unsafe extern "C" fn names_load(ctx: &mut InlineCtx) {
    let mode = read_u32(base() + model::MODE as u64);
    if !model::quickplay_room(mode) {
        return;
    }
    let slot = ctx.registers[model::GATE_SLOT_REGISTER].x() as usize;
    let record = ctx.registers[model::GATE_RECORD_REGISTER].x();
    if slot >= model::SLOTS || record != base() + (model::COUNT_OBJECT + slot * model::SLOT_STRIDE) as u64 {
        return;
    }
    let stored = read_u32(record + model::GATE_COUNT_OFFSET as u64);
    if stored >= model::REMATCH_COUNT {
        return;
    }
    let own = match service() {
        Some(svc) => own_slot(svc),
        None => None,
    };
    if model::shown(mode, slot, own, stored).is_some() {
        let at = &SHOWN as *const u32 as u64;
        ctx.registers[model::GATE_RECORD_REGISTER].set_x(at.wrapping_sub(model::GATE_COUNT_OFFSET as u64));
    }
}

type Path = Line<96>;

fn path(args: core::fmt::Arguments) -> Path {
    let mut path = Path::new();
    let _ = path.write_fmt(args);
    path
}

/// An `nn::fs` file opened to append; closed on drop. A closed file is on
/// the card at once, while Eden keeps an open file's writes until the host
/// file is closed (its `FlushFile` does not reach the host).
struct NxFile {
    handle: nn::fs::FileHandle,
    offset: i64,
}

impl NxFile {
    fn append(path: &mut Path) -> Option<Self> {
        let path = path.with_nul()?.as_ptr();
        unsafe {
            // Fails harmlessly when the file exists.
            nn::fs::CreateFile(path, 0);
            let mut handle = nn::fs::FileHandle { handle: 0 };
            if nn::fs::OpenFile(&mut handle, path, OPEN_WRITE_APPEND) != 0 {
                return None;
            }
            let mut offset = 0;
            if nn::fs::GetFileSize(&mut offset, handle) != 0 {
                nn::fs::CloseFile(handle);
                return None;
            }
            Some(Self { handle, offset })
        }
    }

    fn write(&mut self, bytes: &[u8]) -> bool {
        let option = nn::fs::WriteOption { flags: 0 };
        let written = unsafe {
            nn::fs::WriteFile(
                self.handle,
                self.offset,
                bytes.as_ptr(),
                bytes.len() as u64,
                &option,
            )
        } == 0;
        if written {
            self.offset += bytes.len() as i64;
        }
        written
    }
}

impl Drop for NxFile {
    fn drop(&mut self) {
        unsafe {
            nn::fs::FlushFile(self.handle);
            nn::fs::CloseFile(self.handle);
        }
    }
}

fn append_log(bytes: &[u8]) {
    if let Some(mut log) = NxFile::append(&mut path(format_args!("{DATA_DIR}/events.log"))) {
        log.write(bytes);
    }
}

/// Eden-only diagnostics: an event ring the hook formats into, and a writer
/// thread that appends it to `events.log`.
#[cfg(feature = "diag")]
mod diag {
    use super::*;
    use core::cell::UnsafeCell;
    use std::sync::atomic::fence;

    const EVENT_RING: usize = 32;
    const EVENT_LEN: usize = 160;
    const WRITER_STACK: usize = 16 * 1024;

    /// Shared cell whose accesses are ordered by the slot's `seq`.
    struct Owned<T>(UnsafeCell<T>);
    // SAFETY: see `push` and `drain`.
    unsafe impl<T> Sync for Owned<T> {}

    /// One formatted line; `seq` is the event index + 1 once it is complete.
    struct EventSlot {
        seq: AtomicU64,
        text: Owned<Line<EVENT_LEN>>,
    }

    static EVENTS: [EventSlot; EVENT_RING] = [const {
        EventSlot {
            seq: AtomicU64::new(0),
            text: Owned(UnsafeCell::new(Line::new())),
        }
    }; EVENT_RING];
    static EVENT_HEAD: AtomicU64 = AtomicU64::new(0);

    /// The writer thread's object and stack, static so no heap is involved.
    #[repr(C, align(4096))]
    struct ThreadStack(UnsafeCell<[u8; WRITER_STACK]>);
    #[repr(C, align(16))]
    struct ThreadObject(UnsafeCell<[u8; 0x1c0]>);
    // SAFETY: handed to nn::os once, at startup, and never touched again.
    unsafe impl Sync for ThreadStack {}
    unsafe impl Sync for ThreadObject {}
    static WRITER_STACK_MEMORY: ThreadStack = ThreadStack(UnsafeCell::new([0; WRITER_STACK]));
    static WRITER_THREAD: ThreadObject = ThreadObject(UnsafeCell::new([0; 0x1c0]));

    pub fn push(args: core::fmt::Arguments) {
        let index = EVENT_HEAD.fetch_add(1, Ordering::AcqRel);
        let slot = &EVENTS[index as usize % EVENT_RING];
        slot.seq.store(0, Ordering::Release);
        // SAFETY: this index owns the slot until it publishes `seq`; the
        // writer re-checks `seq` after copying and drops an overwritten line.
        let text = unsafe { &mut *slot.text.0.get() };
        text.clear();
        let _ = write!(text, "{} ", tick());
        let _ = text.write_fmt(args);
        let _ = text.write_char('\n');
        slot.seq.store(index + 1, Ordering::Release);
    }

    /// Copies every published event after `tail` into `events.log`.
    fn drain(tail: &mut u64) {
        let head = EVENT_HEAD.load(Ordering::Acquire);
        if head == *tail {
            return;
        }
        if head - *tail > EVENT_RING as u64 {
            *tail = head - EVENT_RING as u64;
        }
        let Some(mut file) = NxFile::append(&mut path(format_args!("{DATA_DIR}/events.log")))
        else {
            return;
        };
        while *tail < head {
            let slot = &EVENTS[*tail as usize % EVENT_RING];
            let seq = slot.seq.load(Ordering::Acquire);
            if seq == 0 || seq < *tail + 1 {
                break; // still being written
            }
            let mut copy = Line::<EVENT_LEN>::new();
            // SAFETY: read under the sequence check below.
            let text = unsafe { &*slot.text.0.get() };
            let _ = copy.write_str(core::str::from_utf8(text.as_bytes()).unwrap_or(""));
            fence(Ordering::Acquire);
            if seq == *tail + 1 && slot.seq.load(Ordering::Relaxed) == seq {
                file.write(copy.as_bytes());
            }
            *tail += 1;
        }
    }

    extern "C" fn writer_main(_: *mut skyline::libc::c_void) {
        let mut tail = 0;
        loop {
            unsafe {
                nn::os::SleepThread(nn::TimeSpan {
                    nanoseconds: 200_000_000,
                })
            };
            drain(&mut tail);
        }
    }

    pub fn start_writer() -> bool {
        unsafe {
            let thread = WRITER_THREAD.0.get().cast::<nn::os::ThreadType>();
            let priority = nn::os::GetThreadPriority(nn::os::GetCurrentThread());
            let created = nn::os::CreateThread(
                thread,
                writer_main,
                core::ptr::null_mut(),
                WRITER_STACK_MEMORY.0.get().cast::<u8>(),
                WRITER_STACK,
                priority,
            );
            if created != 0 {
                return false;
            }
            nn::os::SetThreadNamePointer(thread, c"quickplay-cancel-fix".as_ptr().cast());
            nn::os::StartThread(thread);
            true
        }
    }
}

/// The site's address, when its 64 bytes are in `.text`.
unsafe fn site_address(site: &Site) -> Option<u64> {
    let base = getRegionAddress(Region::Text) as u64;
    let end = getRegionAddress(Region::Rodata) as u64;
    let address = base + site.offset as u64;
    (address.is_multiple_of(4) && address + 64 <= end).then_some(address)
}

/// The site's instructions now, with its address.
unsafe fn site_words(site: &Site) -> Option<(u64, [u32; chain::WORDS])> {
    site_address(site).map(|address| (address, chain::hook::words_at(address)))
}

/// Whether the plugin can use the site as it is now (see `Site::usable`).
unsafe fn usable(site: &Site) -> bool {
    site_words(site).is_some_and(|(address, words)| site.usable(&words, address))
}

/// Another plugin's hook is on code this plugin relies on.
unsafe fn other_hook(site: &Site) -> bool {
    !site.kind.hooked() && site_words(site).is_some_and(|(_, words)| words != site.stock())
}

/// Hooks `site`, on another plugin's hook there if it finds one.
unsafe fn hook(site: &Site, callback: unsafe extern "C" fn(&mut InlineCtx)) -> (Entry, Outcome) {
    let Some((address, before)) = site_words(site) else {
        return (Entry::Foreign, Outcome::Skipped);
    };
    if !site.usable(&before, address) {
        return (Entry::Foreign, Outcome::Skipped);
    }
    let (entry, outcome) = chain::hook::inline(address, &site.stock(), callback);
    if site.kind == Kind::HookedNearOnly && matches!(outcome, Outcome::Far) {
        // Code jumps into the words a far jump replaced: put them back.
        chain::hook::restore(address, &before);
        return (entry, Outcome::Restored);
    }
    (entry, outcome)
}

fn version_is_supported() -> bool {
    let mut version = nn::oe::DisplayVersion { name: [0; 16] };
    unsafe { nn::oe::GetDisplayVersion(&mut version) };
    let end = version.name.iter().position(|v| *v == 0).unwrap_or(16);
    version.name[..end] == *model::SUPPORTED_VERSION.as_bytes()
}

/// Appends the install line to `events.log` and the Skyline log.
fn report_install(report: &mut Line<640>) {
    let _ = write!(
        report,
        " heap_allocations={}",
        HEAP_ALLOCATIONS.load(Ordering::Relaxed)
    );
    skyline::logging::log(core::str::from_utf8(report.as_bytes()).unwrap_or(""));
    let _ = report.write_char('\n');
    for directory in ["sd:/ultimate", DATA_DIR] {
        if let Some(directory) = path(format_args!("{directory}")).with_nul() {
            unsafe { nn::fs::CreateDirectory(directory.as_ptr()) };
        }
    }
    append_log(report.as_bytes());
}

#[skyline::main(name = "quickplay-cancel-fix")]
pub fn main() {
    let mut report = Line::<640>::new();
    let _ = write!(
        report,
        "{} plugin=quickplay-cancel-fix/{}",
        tick(),
        env!("CARGO_PKG_VERSION")
    );
    #[cfg(feature = "diag")]
    let _ = write!(report, " build=diag");
    if !version_is_supported() {
        let _ = write!(report, " result=unsupported_version");
        report_install(&mut report);
        return;
    }
    TEXT_BASE.store(
        unsafe { getRegionAddress(Region::Text) as u64 },
        Ordering::Relaxed,
    );
    let result = match model::SITES.iter().find(|site| !unsafe { usable(site) }) {
        Some(site) => {
            let _ = write!(report, " site={}", site.name);
            "not_installed"
        }
        None => {
            let (entry, outcome) = unsafe { hook(&model::WAIT, wait_frame) };
            let _ = write!(report, " {}={}/{}", model::WAIT.name, entry.name(), outcome.name());
            if outcome.hooked() {
                // The names are a separate hook: without it the tab and the counts still work.
                let (entry, outcome) = unsafe { hook(&model::GATE, names_load) };
                let _ = write!(report, " {}={}/{}", model::GATE.name, entry.name(), outcome.name());
                // The hold needs all three: the frame that releases it (wait), the leave that drops it, and last
                // the report it changes (ready, a one-word branch only), so it never starts without the others.
                // The config is read again for each joined match; `hold_seconds=0` there turns the hold off.
                let limit = read_hold();
                let mut hold_on = true;
                for (site, callback) in [
                    (&hold::LEAVE, leave_confirmed as unsafe extern "C" fn(&mut InlineCtx)),
                    (&hold::READY, ready_report),
                ] {
                    if !hold_on {
                        break;
                    }
                    let (entry, outcome) = unsafe { hook(site, callback) };
                    let _ = write!(report, " {}={}/{}", site.name, entry.name(), outcome.name());
                    hold_on = outcome.hooked();
                }
                with_gate(|gate| *gate = Gate::new(if hold_on { limit } else { 0 }));
                let ready_sites = [
                    (&ready_leave::COMMAND_VISIBILITY, pending_command as unsafe extern "C" fn(&mut InlineCtx)),
                    (&ready_leave::PENDING_FRAME, pending_input),
                    (&ready_leave::MENU_ROUND_GATE, pending_menu),
                    (&ready_leave::HOST_MENU_ROUND_GATE, pending_host_menu),
                ];
                let ready = if hold_on {
                    ready_leave::install(
                        &ready_sites,
                        |site| unsafe { usable(site) },
                        |site, callback| unsafe { hook(site, callback) }.1.hooked(),
                    )
                } else {
                    Err("hold")
                };
                READY_LEAVE_INSTALLED.store(ready.is_ok(), Ordering::Relaxed);
                let _ = write!(report, " ready_leave={}", ready.is_ok());
                if let Err(site) = ready {
                    let _ = write!(report, " ready_leave_site={site}");
                }
                let _ = write!(report, " hold_frames={}", if hold_on { limit } else { 0 });
                "installed"
            } else {
                "not_installed"
            }
        }
    };
    for site in model::SITES {
        if unsafe { other_hook(site) } {
            let _ = write!(report, " other_hook={}", site.name);
        }
    }
    let _ = write!(report, " result={result}");
    report_install(&mut report);
    #[cfg(feature = "diag")]
    if !diag::start_writer() {
        report.clear();
        let _ = write!(report, "{} writer=not_started", tick());
        report_install(&mut report);
    }
}
