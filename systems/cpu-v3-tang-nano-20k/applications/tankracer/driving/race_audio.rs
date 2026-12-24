//! Four hardware voices with opt-in packed-loop rate control for engine and shield.
#![link_cseg = "frame"]
use super::*;
use crate::integer;
const REPEAT: u16 = 0x8000;
const BLAST: u16 = 16;
const GROUND: u16 = 32;
const HARD_GROUND: u16 = 64;
const TANK: u16 = 128;
const HARD_TANK: u16 = 256;
const LAND: u16 = 512;
const PICKUP: u16 = 1024;
const CONTACT: u16 = 992;
static REQUESTS: Buf<u16, 1> = Buf::new([0]);
// Countdown RPM, spin state/flags, canonical input/clock. Never borrow damage fields.
static CONTROL: Buf<u16, 4> = Buf::new([0; 4]);
static LISTENER: Buf<u16, 5> = Buf::new([0; 5]);
static CONTACT_GAIN: Buf<u16, 3> = Buf::new([0; 3]);
static BLAST_GAIN: Buf<u16, 1> = Buf::new([0]);
static AMBIENT_GAIN: Buf<u16, 1> = Buf::new([0]);
static OTHER_ENGINE: Buf<u16, 4> = Buf::new([0; 4]);
static REMOTE_FIRE: Buf<u16, 2> = Buf::new([0; 2]);
static BIRD_EVENT: Buf<u16, 1> = Buf::new([0]);
static STREAM_ORDER: Buf<u16, 8> = Buf::new([256, 2, 258, 256, 512, 256, 258, 2]);
static FIRE_CLIPS: Buf<u16, 6> = Buf::new([
    0,
    SFX_CLANK,
    SFX_CANNON,
    SFX_ROCKET,
    SFX_CONCUSSION,
    SFX_BOOST,
]);

#[inline]
pub fn prepare(rpm: fix32, flags: fix32, spin: fix32) {
    fix32::store_words(CONTROL.as_array(), 0, rpm);
    CONTROL.as_array()[2u16] = (CONTROL.as_array()[2u16] & 4)
        | (spin > fix32::zero()) as u16
        | ((flags.lo_bits() & 5) << 1);
}
#[inline]
pub fn turret(moving: bool) {
    CONTROL.as_array()[2u16] = (CONTROL.as_array()[2u16] & 65531) | ((moving as u16) << 2);
}
#[inline]
pub fn input(frame: Array<u16>) {
    let reverse = fix32::load_words(frame, 38) < fix32::zero()
        && fix32::load_words(frame, 40) == fix32::zero();
    let early = fix32::load_words(frame, 52) <= fix32::from_words(200, 0);
    let active = fix32::load_words(frame, 6) != fix32::zero();
    CONTROL.as_array()[3u16] = (frame[0u16] & 255)
        | ((reverse as u16) << 8)
        | ((early as u16) << 9)
        | ((active as u16) << 10);
}
pub fn pickup() {
    REQUESTS.as_array()[0u16] |= PICKUP;
}
pub fn explosion() {
    REQUESTS.as_array()[0u16] |= BLAST;
    BLAST_GAIN.as_array()[0u16] = 14;
}
fn range_gain(position: Array<u16>) -> u16 {
    let mut listener = LISTENER.as_array();
    let mut gain = 14u16;
    if listener[4u16] != 0 {
        let x = (fix32::load_words(position, 0) - fix32::load_words(listener, 0)).abs();
        let z = (fix32::load_words(position, 4) - fix32::load_words(listener, 2)).abs();
        let mut distance = x;
        if z > distance {
            distance = z;
        }
        if distance > fix32::from_words(0, 2) {
            return 0;
        }
        if distance > fix32::from_words(0, 1) {
            gain = 1;
        } else if distance > fix32::from_words(32768, 0) {
            gain = 3;
        } else if distance > fix32::from_words(16384, 0) {
            gain = 7;
        }
    }
    gain
}
pub fn explosion_at(position: Array<u16>) {
    let gain = range_gain(position);
    if gain == 0 {
        return;
    }
    REQUESTS.as_array()[0u16] |= BLAST;
    if gain > BLAST_GAIN.as_array()[0u16] {
        BLAST_GAIN.as_array()[0u16] = gain;
    }
}
pub fn fire(weapon: u16) {
    if weapon == 8 {
        return;
    }
    let kind = if weapon == 1 || weapon == 2 {
        1u16
    } else if weapon == 3 {
        3u16
    } else if weapon == 5 {
        4u16
    } else if weapon == 7 {
        5u16
    } else {
        2u16
    };
    let mut events = REQUESTS.as_array();
    events[0u16] = (events[0u16] & 65520) | kind;
}
#[inline]
fn magnitude(delta: Array<u16>) -> fix32 {
    let x = fix32::load_words(delta, 0).abs();
    let y = fix32::load_words(delta, 2).abs();
    let z = fix32::load_words(delta, 4).abs();
    if y > x && y > z {
        return y + integer::sar(x, 2) + integer::sar(z, 2);
    }
    if x >= y && x > z {
        return x + integer::sar(y, 2) + integer::sar(z, 2);
    }
    z + integer::sar(x, 2) + integer::sar(y, 2)
}
#[inline]
fn scaled_gain(value: fix32, shift: u16) -> u16 {
    if value <= fix32::zero() {
        return 0;
    }
    let mut bucket = (value.lo_bits() >> 12) | (value.hi_bits() << 4);
    if value.hi_bits() > 8 || bucket > 128 {
        bucket = 128;
    }
    let gain = (bucket * 7) >> shift;
    if gain > 14 {
        return 14;
    }
    gain
}
pub fn collision(aux: Array<u16>) {
    contact(aux, fix32::zero());
}
pub fn contact(aux: Array<u16>, penetration: fix32) {
    contact_scaled(aux, penetration, 14);
}
pub fn contact_at(aux: Array<u16>, penetration: fix32, position: Array<u16>) {
    if !RACE_RATE_AUDIO {
        return;
    }
    let scale = range_gain(position);
    if scale != 0 {
        contact_scaled(aux, penetration, scale);
    }
}
/// Quantized source event input, shared by the native-event replay adapter.
pub fn contact_signal(bits: u16, ground: u16, tank: u16, land: u16) {
    let hard = if bits & HARD_GROUND != 0 {
        ground
    } else {
        tank
    };
    merge_contact(bits, ground, tank, land, hard);
}
fn merge_contact(bits: u16, ground: u16, tank: u16, land: u16, hard: u16) {
    let old = REQUESTS.as_array()[0u16];
    let mut gain = CONTACT_GAIN.as_array();
    if bits & (GROUND | HARD_GROUND) != 0 {
        let mut lo = ground;
        let mut hi = if bits & HARD_GROUND != 0 { hard } else { 0u16 };
        if old & (GROUND | HARD_GROUND) != 0 {
            if gain[0u16] & 255 > lo {
                lo = gain[0u16] & 255;
            }
            if gain[0u16] >> 8 > hi {
                hi = gain[0u16] >> 8;
            }
        }
        gain[0u16] = lo | (hi << 8);
    }
    if bits & (TANK | HARD_TANK) != 0 {
        let mut lo = tank;
        let mut hi = if bits & HARD_TANK != 0 { hard } else { 0u16 };
        if old & (TANK | HARD_TANK) != 0 {
            if gain[1u16] & 255 > lo {
                lo = gain[1u16] & 255;
            }
            if gain[1u16] >> 8 > hi {
                hi = gain[1u16] >> 8;
            }
        }
        gain[1u16] = lo | (hi << 8);
    }
    if bits & LAND != 0 && (old & LAND == 0 || land > gain[2u16]) {
        gain[2u16] = land;
    }
    REQUESTS.as_array()[0u16] = old | bits;
}
fn contact_scaled(aux: Array<u16>, penetration: fix32, scale: u16) {
    let tank = magnitude(unsafe { aux.as_ptr().add(4).as_u16_array() });
    let mut ground = magnitude(unsafe { aux.as_ptr().add(10).as_u16_array() });
    let scenery = fix32::load_words(aux, 34);
    if scenery > ground {
        ground = scenery;
    }
    let low = fix32::from_words(34464, 1);
    let mut bits = 0u16;
    if ground > low {
        bits |= GROUND;
    }
    if ground > fix32::from_words(6784, 6) {
        bits |= HARD_GROUND;
    }
    if tank > low {
        bits |= TANK;
    }
    if tank > fix32::from_words(37856, 4) {
        bits |= HARD_TANK;
    }
    if penetration > fix32::from_words(36224, 91) {
        bits |= LAND;
    }
    let mut ground_gain = scaled_gain(ground - low, 6);
    let mut tank_gain = scaled_gain(tank - low, 5);
    let mut land_gain = scaled_gain(
        integer::sar(penetration - fix32::from_words(36224, 91), 3),
        6,
    );
    if RACE_RATE_AUDIO {
        let mut hard_gain = 14u16;
        if scale < 14 {
            ground_gain = (ground_gain * scale) >> 4;
            tank_gain = (tank_gain * scale) >> 4;
            land_gain = (land_gain * scale) >> 4;
            hard_gain = (14 * scale) >> 4;
        }
        if ground_gain == 0 && (bits & HARD_GROUND == 0 || hard_gain == 0) {
            bits &= !(GROUND | HARD_GROUND);
        }
        if tank_gain == 0 && (bits & HARD_TANK == 0 || hard_gain == 0) {
            bits &= !(TANK | HARD_TANK);
        }
        if land_gain == 0 {
            bits &= !LAND;
        }
        merge_contact(bits, ground_gain, tank_gain, land_gain, hard_gain);
    } else {
        let mut gain = CONTACT_GAIN.as_array();
        gain[0u16] = ground_gain;
        gain[1u16] = tank_gain;
        gain[2u16] = land_gain;
        if bits != 0 {
            REQUESTS.as_array()[0u16] |= bits;
        }
    }
}

#[inline]
fn physical_page(page: u16) -> u16 {
    let pair = RACE_PAGE_MAP.as_array()[page >> 1];
    let mapped = (pair >> ((page & 1) << 3)) & 255;
    let physical = if mapped >= 128 {
        (RACE_PCM.first_sector >> 6) + (mapped - 128)
    } else {
        mapped
    };
    physical
}
#[inline]
fn send(voice: u16, page: u16) {
    let physical = physical_page(page);
    let mode = if (RACE_RATE_AUDIO && (voice == 0 || voice == 3) && page == 1)
        || (RACE_RATE_SHIELD && voice == 3 && page == SFX_RATE_SHIELD & 255)
        || (RACE_RATE_START && voice == 3 && page == SFX_RATE_START & 255)
    {
        4096u16
    } else {
        0u16
    };
    dev_send(3, 6, mode | (voice << 10) | physical);
}
#[inline]
fn gain(voice: u16, value: u16) {
    if RACE_RATE_AUDIO {
        rate_control::request(voice, (value << 6) | value);
    } else {
        dev_send(3, 5, (voice << 12) | (value << 6) | value);
    }
}
fn init(voice: u16, value: u16) {
    send(voice, 0);
    while dev_recv(3, 7) & 1 != 0 {}
    gain(voice, value);
}
pub fn start() {
    if RACE_RATE_AUDIO {
        if physical_page(1) & 7 != 0
            || (RACE_RATE_SHIELD && physical_page(SFX_RATE_SHIELD & 255) & 7 != 0)
            || (RACE_RATE_START && physical_page(SFX_RATE_START & 255) & 7 != 0)
        {
            halt(0x7fa2);
        }
        rate_control::reset();
        rate_control::request(4, ENGINE_RATE_INITIAL);
        if RACE_RATE_START {
            rate_control::request(5, START_RATE_INITIAL);
        }
        if RACE_RATE_SHIELD && !RACE_RATE_START {
            rate_control::request(5, SHIELD_RATE_INITIAL);
        }
    }
    if RACE_PCM.first_sector & 63 != 0
        || (RACE_PCM.first_sector >> 6) + RACE_AUDIO_PHYSICAL_PAGES > 1024
    {
        halt(0x7fa0);
    }
    init(0, if RACE_RATE_AUDIO { 18 } else { 10 });
    init(1, 12);
    init(2, 14);
    init(3, if RACE_RATE_START { 36 } else { 14 });
    if RACE_RATE_AUDIO {
        while rate_control::pending() {
            rate_control::flush();
        }
    }
    while dev_recv(3, 7) & 1 != 0 {}
    dev_send(3, 7, 1);
}
struct Voice {
    clip: u16,
    cursor: u16,
    cue_gain: u16,
    active_gain: u16,
    pending_gain: u16,
}
fn quiet() -> Voice {
    Voice {
        clip: 65535,
        cursor: REPEAT,
        cue_gain: 14,
        active_gain: 65535,
        pending_gain: 0,
    }
}
fn warm(voice: u16) -> Voice {
    let mut value = quiet();
    if RACE_RATE_AUDIO {
        let gain = rate_control::gain_value(voice);
        value.active_gain = gain;
        value.pending_gain = gain;
    }
    value
}
impl Voice {
    fn request(&mut self, clip: u16) {
        self.request_gain(clip, 14);
    }
    fn request_gain(&mut self, clip: u16, value: u16) {
        self.clip = clip;
        self.cursor = clip & 255;
        self.cue_gain = value;
    }
    #[inline]
    fn busy(&self) -> bool {
        self.cursor & REPEAT == 0
    }
    #[inline]
    fn service_gain(&mut self, voice: u16, status: u16) {
        // A writable mailbox means its previous page has become active. Apply
        // that page's gain, not a newly queued one-shot over the old background.
        if status & (4 << voice) == 0 && self.active_gain != self.pending_gain {
            gain(voice, self.pending_gain);
            self.active_gain = self.pending_gain;
        }
    }
    fn pump(&mut self, voice: u16, status: u16, background: u16) {
        self.pump_gain(voice, status, background, 14);
    }
    #[inline]
    fn pump_gain(&mut self, voice: u16, status: u16, background: u16, value: u16) {
        if status & (4 << voice) != 0 {
            return;
        }
        if ((RACE_RATE_AUDIO && (voice == 0 || voice == 3) && background == SFX_RATE_ENGINE)
            || (RACE_RATE_SHIELD && voice == 3 && background == SFX_RATE_SHIELD)
            || (RACE_RATE_START && voice == 3 && background == SFX_RATE_START))
            && self.clip == background
            && !self.busy()
        {
            self.pending_gain = value;
            return;
        }
        let mut page = self.cursor & 255;
        if self.busy() && page < self.clip >> 8 {
            send(voice, page);
            self.cursor = page + 1;
            self.pending_gain = self.cue_gain;
            return;
        }
        if RACE_RATE_STREAM && (background == SFX_STREAM || background == SFX_SKID) {
            let index = if self.clip == background && !self.busy() {
                self.cursor & 15
            } else {
                0u16
            };
            let part = if background == SFX_SKID {
                // Two interchangeable grains. LSB first: 0100101100110011.
                (0xccd2u16 >> index) & 1
            } else {
                let pair = STREAM_ORDER.as_array()[index >> 1];
                (pair >> ((index & 1) << 3)) & 255
            };
            send(voice, (background & 255) + part);
            self.clip = background;
            self.cursor = REPEAT | ((index + 1) & 15);
            self.pending_gain = value;
            return;
        }
        if self.clip != background || self.busy() {
            self.clip = background;
            page = background & 255;
        } else if background == 0 {
            return;
        } else if page >= background >> 8 {
            page = background & 255;
        }
        send(voice, page);
        self.cursor = REPEAT | (page + 1);
        self.pending_gain = if background == 0 { 0 } else { value };
    }
}
pub struct Mixer {
    motor: Voice,
    motor_bin: u16,
    weapon: Voice,
    impact: Voice,
    feedback: Voice,
    signal: u16,
    horn: u16,
    contact: u16,
    hold: u16,
    skid: bool,
    reverse_ms: u16,
    shield_hz: u16,
    shield_remainder: u16,
    start_left_ms: u16,
    start_paused: bool,
    rate_target_clip: u16,
    rate_target_step: u16,
    bird_left: u16,
    bird_wait_ms: u16,
    bird_gain: u16,
    shielded: bool,
    surface: bool,
}
impl Mixer {
    pub fn new() -> Self {
        Self {
            motor: warm(0),
            motor_bin: ENGINE_BINS,
            weapon: warm(1),
            impact: warm(2),
            feedback: warm(3),
            signal: 0,
            horn: 0,
            contact: 0,
            hold: 0,
            skid: false,
            reverse_ms: 0,
            shield_hz: 22050,
            shield_remainder: 0,
            start_left_ms: 0,
            start_paused: false,
            rate_target_clip: 0,
            rate_target_step: 0,
            bird_left: 0,
            bird_wait_ms: 0,
            bird_gain: 0,
            shielded: false,
            surface: false,
        }
    }
    fn feedback_rate(&mut self, clip: u16, step: u16) -> bool {
        if self.feedback.clip == clip && !self.feedback.busy() {
            self.rate_target_clip = 0;
            rate_control::request(5, step);
            return true;
        }
        if self.rate_target_clip != clip {
            self.rate_target_clip = clip;
            self.rate_target_step = step;
        }
        let old = self.feedback.clip;
        if old == SFX_RATE_ENGINE
            || (RACE_RATE_SHIELD && old == SFX_RATE_SHIELD)
            || (RACE_RATE_START && old == SFX_RATE_START)
        {
            // A different source starts at phase zero. Rate-to-rate replacement
            // preserves phase, so mute and activate an ordinary silent page
            // before setting the new step and queuing the new rate table.
            self.feedback.pending_gain = 0;
            rate_control::request(3, 0);
            if rate_control::gain_value(3) != 0 {
                return false;
            }
            self.feedback.pump_gain(3, 0, 0, 0);
            return false;
        }
        rate_control::request(5, self.rate_target_step);
        rate_control::accepted(5) == self.rate_target_step
    }
    // Lane 3 is the only other variable-rate output. While shielding,
    // use a spare PCM lane for local cues. Never evict a shot or a hard
    // contact for a horn. A pickup may replace the tail of an older impact.
    fn shield_cue(&mut self, clip: u16, cursor: u16, value: u16) -> bool {
        if !self.weapon.busy() || self.weapon.clip == SFX_REVERSE {
            self.weapon.request_gain(clip, value);
            self.weapon.cursor = cursor;
        } else if !self.impact.busy() || self.impact.clip == SFX_REVERSE
            || (clip == SFX_PICKUP && self.impact.cursor > (self.impact.clip & 255))
        {
            self.impact.request_gain(clip, value);
            self.impact.cursor = cursor;
        } else {
            return false;
        }
        true
    }
    pub fn pause(&mut self) {
        if !RACE_RATE_START || self.start_left_ms == 0 || self.feedback.clip != SFX_RATE_START {
            self.silence();
            return;
        }
        // Keep the start table and its phase. Mute before freezing it; on
        // resume restore its step before allowing the gain to rise again.
        self.start_paused = true;
        let status = dev_recv(3, 7);
        let mut voice = 0u16;
        while voice < 3 {
            if status & (4 << voice) == 0 {
                send(voice, 0);
            }
            gain(voice, 0);
            voice += 1;
        }
        gain(3, 0);
        self.feedback.pending_gain = 0;
        self.feedback.active_gain = 0;
        if rate_control::gain_value(3) == 0 {
            rate_control::request(5, 0);
        }
        self.motor = quiet();
        self.motor.active_gain = 0;
        self.weapon = quiet();
        self.weapon.active_gain = 0;
        self.impact = quiet();
        self.impact.active_gain = 0;
        self.motor_bin = ENGINE_BINS;
        rate_control::flush();
    }
    pub fn silence(&mut self) -> bool {
        let status = dev_recv(3, 7);
        let mut voice = 0u16;
        while voice < 4 {
            if status & (4 << voice) == 0 {
                send(voice, 0);
            }
            gain(voice, 0);
            voice += 1;
        }
        REQUESTS.as_array()[0u16] = 0;
        BLAST_GAIN.as_array()[0u16] = 0;
        self.motor = quiet();
        self.motor_bin = ENGINE_BINS;
        self.weapon = quiet();
        self.impact = quiet();
        self.feedback = quiet();
        self.motor.active_gain = 0;
        self.weapon.active_gain = 0;
        self.impact.active_gain = 0;
        self.feedback.active_gain = 0;
        self.contact = 0;
        self.hold = 0;
        self.skid = false;
        self.reverse_ms = 0;
        self.shielded = false;
        self.shield_remainder = 0;
        self.start_left_ms = 0;
        self.start_paused = false;
        self.rate_target_clip = 0;
        OTHER_ENGINE.as_array()[1u16] = 0;
        REMOTE_FIRE.as_array()[0u16] = 0;
        AMBIENT_GAIN.as_array()[0u16] = 0;
        BIRD_EVENT.as_array()[0u16] = 0;
        self.bird_left = 0;
        self.surface = false;
        if RACE_RATE_AUDIO {
            rate_control::flush();
            return status & 60 == 0 && !rate_control::pending();
        }
        status & 60 == 0
    }
    pub fn stop(&mut self) {
        let mut frames = 0u16;
        while frames < 12 {
            if self.silence() {
                return;
            }
            let index = dev_recv(3, 0);
            while dev_recv(3, 0) == index {}
            frames += 1;
        }
        halt(0x7fa1);
    }
    pub fn update(
        &mut self,
        state: &scene_parent::State,
        player: &player_world::Player,
        keys: u16,
        finished: bool,
    ) {
        let car = &state.cars[state.slots[0u16]];
        let mut listener = LISTENER.as_array();
        fix32::store_words(listener, 0, fix32::load_words(car.motion, 18));
        fix32::store_words(listener, 2, fix32::load_words(car.motion, 22));
        listener[4u16] = 1;
        let control = CONTROL.as_array();
        let controls = control[3u16];
        let flags = control[2u16];
        let events = REQUESTS.as_array()[0u16];
        REQUESTS.as_array()[0u16] = 0;
        let blast_gain = BLAST_GAIN.as_array()[0u16];
        BLAST_GAIN.as_array()[0u16] = 0;
        let mut remote_clip = if RACE_RATE_AUDIO {
            REMOTE_FIRE.as_array()[0u16]
        } else {
            0u16
        };
        let remote_gain = if RACE_RATE_AUDIO {
            REMOTE_FIRE.as_array()[1u16]
        } else {
            0u16
        };
        let mut other = OTHER_ENGINE.as_array();
        if RACE_RATE_AUDIO {
            REMOTE_FIRE.as_array()[0u16] = 0;
            if other[2u16] != 0 {
                other[2u16] -= 1;
            } else {
                other[1u16] = 0;
            }
        }
        let weapon_index = events & 15;
        if weapon_index != 0 {
            let weapon = FIRE_CLIPS.as_array()[weapon_index];
            if !(weapon == SFX_BOOST && self.weapon.clip == weapon && self.weapon.busy()) {
                if RACE_RATE_AUDIO
                    && weapon == SFX_CLANK
                    && self.weapon.busy()
                    && (!self.impact.busy() || self.impact.cue_gain < 6)
                {
                    self.impact.request_gain(weapon, 18);
                } else {
                    self.weapon
                        .request_gain(weapon, if RACE_RATE_AUDIO { 18 } else { 12 });
                }
            }
        }
        if RACE_RATE_AUDIO
            && remote_clip != 0
            && self.weapon.clip == remote_clip
            && self.weapon.busy()
            && self.weapon.cursor <= (self.weapon.clip & 255) + 2
        {
            // Near-simultaneous identical shots share the attack and gain,
            // preserving lane 3 for driving/ambient sound.
            self.weapon.cue_gain += remote_gain >> 1;
            if self.weapon.cue_gain > 26 {
                self.weapon.cue_gain = 26;
            }
            if self.weapon.cursor > (self.weapon.clip & 255) {
                self.weapon.pending_gain = self.weapon.cue_gain;
            }
            remote_clip = 0;
        }
        let surface = car.visible
            && (car.ground.material0 == fix32::from_words(8, 0)
                || car.ground.material1 == fix32::from_words(8, 0));
        let surface_edge = surface && !self.surface;
        self.surface = surface;
        let entered = events & !self.contact & CONTACT;
        // Treat intermittent solver contacts as one scrape. A stronger
        // class or a landing may still start once during the same scrape.
        if events & CONTACT != 0 {
            self.contact |= events & CONTACT;
            self.hold = 6;
        } else if self.hold != 0 {
            self.hold -= 1;
            if self.hold == 0 {
                self.contact = 0;
            }
        }
        if entered != 0 {
            if !self.impact.busy() || entered & (HARD_GROUND | HARD_TANK | LAND) != 0 {
                let gains = CONTACT_GAIN.as_array();
                let mut clip = SFX_CRASH;
                let mut value = if RACE_RATE_AUDIO {
                    gains[0u16] & 255
                } else {
                    gains[0u16]
                };
                if entered & LAND != 0 && gains[2u16] != 0 {
                    clip = SFX_LAND;
                    value = gains[2u16];
                } else if entered & HARD_TANK != 0 {
                    clip = SFX_HARD_COLLIDE;
                    value = if RACE_RATE_AUDIO {
                        gains[1u16] >> 8
                    } else {
                        14
                    };
                } else if entered & HARD_GROUND != 0 {
                    clip = SFX_HARD_CRASH;
                    value = if RACE_RATE_AUDIO {
                        gains[0u16] >> 8
                    } else {
                        14
                    };
                } else if entered & TANK != 0 {
                    clip = SFX_COLLIDE;
                    value = if RACE_RATE_AUDIO {
                        gains[1u16] & 255
                    } else {
                        gains[1u16]
                    };
                }
                let keep_tail = RACE_RATE_AUDIO
                    && self.impact.busy()
                    && value <= self.impact.cue_gain + 2
                    && !(entered & (HARD_GROUND | HARD_TANK) != 0 && self.impact.clip != clip);
                if value != 0 && !keep_tail {
                    self.impact.request_gain(clip, value);
                }
            }
        }
        if events & BLAST != 0
            && (!self.impact.busy()
                || (RACE_RATE_AUDIO
                    && (blast_gain > self.impact.cue_gain + 1
                        || (self.impact.clip == SFX_CLANK && blast_gain >= 6))))
        {
            self.impact.request_gain(SFX_BLAST, blast_gain);
        }
        if surface_edge && !self.impact.busy() {
            let rpm = if controls & 1536 == 512 {
                fix32::load_words(control, 0).abs()
            } else {
                fix32::load_words(car.drive, 16).abs()
            };
            let value = scaled_gain(rpm, 5);
            if value != 0 {
                self.impact.request_gain(SFX_SURFACE, value);
            }
        }
        // Audio thresholds differ from the HUD's 1500/1000 ms display stages.
        // The canonical countdown is clamped to 0..3000, so its low word suffices.
        let remaining = player.clock[0u16];
        let signal = if remaining == 0 {
            4u16
        } else if remaining > 2000 {
            1u16
        } else if remaining > 1000 {
            2u16
        } else {
            3u16
        };
        let horn = keys & 256;
        let reverse = !finished && car.visible && controls & 256 != 0;
        let dt = controls & 255;
        if RACE_RATE_STREAM {
            if BIRD_EVENT.as_array()[0u16] != 0 {
                self.bird_gain = BIRD_EVENT.as_array()[0u16];
                BIRD_EVENT.as_array()[0u16] = 0;
                self.bird_left = 1;
                self.bird_wait_ms = FLAP_DELAY_MS;
            }
            if self.bird_wait_ms > dt {
                self.bird_wait_ms -= dt;
            } else {
                self.bird_wait_ms = 0;
            }
        }

        let reverse_due = reverse && self.reverse_ms < dt;
        if !reverse {
            self.reverse_ms = 0;
        } else if self.reverse_ms >= dt {
            self.reverse_ms -= dt;
        }
        if RACE_RATE_START {
            if self.signal == 0 && remaining != 0 {
                self.start_left_ms = remaining + 1100;
            }
            if self.start_paused {
                rate_control::request(5, START_RATE_INITIAL);
                if rate_control::accepted(5) == START_RATE_INITIAL {
                    self.start_paused = false;
                }
            }
            if !self.start_paused {
                if self.start_left_ms > dt {
                    self.start_left_ms -= dt;
                } else {
                    self.start_left_ms = 0;
                }
            }
        }
        let starting = RACE_RATE_START && self.start_left_ms != 0;
        let shield = car.visible && flags & 1 != 0;
        let reserve_shield = RACE_RATE_SHIELD && shield;
        if starting {
            // The complete fixed start sequence is one pre-recorded rate table.
        } else if !RACE_RATE_START
            && !finished
            && signal != self.signal
            && signal >= 1
            && signal <= 4
        {
            self.feedback.request_gain(
                if signal == 4 { SFX_GO } else { SFX_COUNT },
                if RACE_RATE_AUDIO { 36 } else { 28 },
            );
        } else if reserve_shield {
            let old = self.feedback.clip;
            let cursor = self.feedback.cursor;
            if self.feedback.busy() {
                // The mailbox may still own the previous page. Only the
                // remaining one-shot cursor moves, never its hardware gain.
                self.feedback.cursor = REPEAT;
            }
            if events & PICKUP != 0 {
                if !self.shield_cue(SFX_PICKUP, SFX_PICKUP & 255, 14) {
                    // Two fresh attacks win this tick. Retry the pickup.
                    pickup();
                }
            } else if cursor & REPEAT == 0 && cursor < old >> 8
                && (old == SFX_PICKUP || old == SFX_HORN || old == SFX_REVERSE)
            {
                self.shield_cue(old, cursor, self.feedback.cue_gain);
            } else if horn != 0 && self.horn == 0 {
                self.shield_cue(SFX_HORN, SFX_HORN & 255, 14);
            } else if reverse_due && self.shield_cue(SFX_REVERSE, SFX_REVERSE & 255, 14) {
                self.reverse_ms = 1000;
            }
        } else if events & PICKUP != 0
            && (!self.feedback.busy()
                || (self.feedback.clip != SFX_COUNT && self.feedback.clip != SFX_GO))
        {
            self.feedback.request(SFX_PICKUP);
        } else if horn != 0
            && self.horn == 0
            && (!self.feedback.busy() || self.feedback.clip == SFX_REVERSE)
        {
            self.feedback.request(SFX_HORN);
        } else if reverse_due && !self.feedback.busy() {
            self.feedback.request(SFX_REVERSE);
            self.reverse_ms = 1000;
        } else if RACE_RATE_AUDIO && remote_clip != 0 && !self.feedback.busy() {
            self.feedback.request_gain(remote_clip, remote_gain);
        } else if RACE_RATE_STREAM
            && self.bird_left != 0
            && self.bird_wait_ms == 0
            && !self.feedback.busy()
        {
            self.feedback.request_gain(SFX_FLAP, self.bird_gain);
            self.bird_left -= 1;
        }
        self.signal = signal;
        self.horn = horn;
        if shield {
            if !self.shielded {
                self.shield_hz = 22050;
                self.shield_remainder = 0;
            }
            let mut change = 50u16;
            if RACE_RATE_SHIELD {
                // The source changes by 50 Hz per 16 ms update. Preserve its
                // time scale when the game updates at 30 fps (33/34 ms).
                self.shield_remainder += dt;
                change = (self.shield_remainder >> 4) * 50;
                self.shield_remainder &= 15;
            }
            if flags & 8 != 0 && self.shield_hz > 15000 {
                self.shield_hz -= change;
                if RACE_RATE_SHIELD && self.shield_hz < 15000 {
                    self.shield_hz = 15000;
                }
            } else if flags & 2 != 0 && self.shield_hz < 30000 {
                self.shield_hz += change;
                if RACE_RATE_SHIELD && self.shield_hz > 30000 {
                    self.shield_hz = 30000;
                }
            }
        }
        self.shielded = shield;
        let status = dev_recv(3, 7);
        self.motor.service_gain(0, status);
        self.weapon.service_gain(1, status);
        self.impact.service_gain(2, status);
        self.feedback.service_gain(3, status);
        if RACE_RATE_AUDIO {
            let rpm = if controls & 1536 == 512 {
                fix32::load_words(control, 0)
            } else {
                fix32::load_words(car.drive, 16)
            };
            rate_control::request(
                4,
                rate_control::engine_step(rate_control::engine_frequency(rpm)),
            );
            self.motor.pump_gain(0, status, SFX_RATE_ENGINE, 18);
        } else if status & 4 == 0 {
            let rpm = if controls & 1536 == 512 {
                fix32::load_words(control, 0).abs()
            } else {
                fix32::load_words(car.drive, 16).abs()
            };
            let mut bin = (rpm.lo_bits() >> 14) | (rpm.hi_bits() << 2);
            let fraction = rpm.lo_bits() & 16383;
            if fraction >= 8192 {
                bin += 1;
            }
            if rpm.hi_bits() >= 4 || bin >= ENGINE_BINS {
                bin = ENGINE_BINS - 1;
            }
            let old = self.motor_bin;
            if old < ENGINE_BINS {
                if bin == old + 1 && fraction >= 8192 && fraction < 9216 {
                    bin = old;
                } else if old == bin + 1 && fraction > 7168 && fraction < 8192 {
                    bin = old;
                }
            }
            self.motor_bin = bin;
            self.motor
                .pump_gain(0, status, ENGINE_CLIPS.as_array()[bin], 10);
        }
        if status & 8 == 0 && self.weapon.clip != 0 {
            self.weapon.pump_gain(1, status, 0, 0);
        }
        if status & 16 == 0 && self.impact.clip != 0 {
            self.impact.pump_gain(2, status, 0, 0);
        }
        if RACE_RATE_AUDIO {
            rate_control::flush();
        }
        if status & 32 == 0 {
            if starting {
                if self.start_paused {
                    return;
                }
                if self.feedback_rate(SFX_RATE_START, START_RATE_INITIAL) {
                    self.feedback.pump_gain(3, status, SFX_RATE_START, 36);
                }
                return;
            }
            if self.feedback.busy() && self.feedback.cursor < self.feedback.clip >> 8 {
                if RACE_RATE_AUDIO {
                    self.rate_target_clip = 0;
                }
                self.feedback.pump_gain(3, status, 0, 0);
                return;
            }
            let lateral = fix32::load_words(car.drive, 24).abs();
            self.skid = car.visible
                && (car.ground.material0 == fix32::from_words(1, 0)
                    || car.ground.material1 == fix32::from_words(1, 0))
                && lateral
                    > if self.skid {
                        fix32::from_words(50000, 0)
                    } else {
                        fix32::from_words(60000, 0)
                    };
            let mut background = 0u16;
            let mut value = 0u16;
            let mut step = 0u16;
            if shield {
                background = if RACE_RATE_SHIELD {
                    SFX_RATE_SHIELD
                } else if self.shield_hz < 20000 {
                    SFX_SHIELD_LOW
                } else if self.shield_hz > 25000 {
                    SFX_SHIELD_HIGH
                } else {
                    SFX_SHIELD
                };
                value = 14;
                if RACE_RATE_SHIELD {
                    step = rate_control::shield_step(self.shield_hz);
                }
            } else if car.visible
                && (car.ground.has_extra != fix32::zero()
                    || car.ground.material0 == fix32::from_words(3, 0)
                    || car.ground.material1 == fix32::from_words(3, 0))
            {
                background = SFX_WATER;
                let rpm = if controls & 1536 == 512 {
                    fix32::load_words(control, 0).abs()
                } else {
                    fix32::load_words(car.drive, 16).abs()
                };
                value = scaled_gain(rpm, 5);
            } else if self.skid {
                background = SFX_SKID;
                value = scaled_gain(lateral - fix32::from_words(50000, 0), 4);
            } else if car.visible && flags & 4 != 0 {
                background = SFX_TURRET;
                value = 10;
            } else if RACE_RATE_STREAM && AMBIENT_GAIN.as_array()[0u16] != 0 {
                background = SFX_STREAM;
                value = (AMBIENT_GAIN.as_array()[0u16] * 3) >> 1;
            } else if RACE_RATE_AUDIO && other[1u16] != 0 {
                background = SFX_RATE_ENGINE;
                value = other[1u16];
                step = rate_control::engine_step(other[0u16]);
            }
            if (background == SFX_RATE_ENGINE
                || (RACE_RATE_SHIELD && background == SFX_RATE_SHIELD))
                && !self.feedback_rate(background, step)
            {
                return;
            }
            self.feedback.pump_gain(3, status, background, value);
        }
    }
}

/// Publish the selected ambient region without generating another gameplay query.
pub fn ambient_level(value: u16) {
    if RACE_RATE_STREAM {
        AMBIENT_GAIN.as_array()[0u16] = value;
    }
}

/// Reuse the scene's committed sound selection and published camera position.
pub fn ambient_selected(sounds: Array<u16>, selected: fix32, count: u16, camera: Array<u16>) {
    if !RACE_RATE_STREAM {
        return;
    }
    ambient_level(0);
    if selected.hi_bits() != 0 || selected.lo_bits() >= count {
        return;
    }
    let row = unsafe {
        sounds
            .as_ptr()
            .add((selected.lo_bits() * 10) as i16)
            .as_u16_array()
    };
    if fix32::load_words(row, 8) != fix32::from_words(STREAM_SAMPLE_LO, STREAM_SAMPLE_HI) {
        return;
    }
    let x = (fix32::load_words(row, 0) - fix32::load_words(camera, 0)).abs();
    let z = (fix32::load_words(row, 4) - fix32::load_words(camera, 4)).abs();
    let mut d = x;
    if z > d {
        d = z;
    }
    let value = if d <= fix32::from_words(8192, 0) {
        14u16
    } else if d <= fix32::from_words(12288, 0) {
        11u16
    } else if d <= fix32::from_words(16384, 0) {
        8u16
    } else if d <= fix32::from_words(24576, 0) {
        5u16
    } else if d <= fix32::from_words(32768, 0) {
        4u16
    } else if d <= fix32::from_words(49152, 0) {
        2u16
    } else if d <= fix32::from_words(0, 2) {
        1u16
    } else {
        0u16
    };
    ambient_level(value);
}

/// One nearby engine uses the existing engine table on lane 3 when effects allow.
pub fn other_event(hz: u16, gain: u16) {
    if RACE_RATE_AUDIO {
        OTHER_ENGINE.as_array()[0u16] = hz;
        OTHER_ENGINE.as_array()[1u16] = gain;
        OTHER_ENGINE.as_array()[2u16] = 8;
    }
}
pub fn nearby(owner: u16, drive: Array<u16>, motion: Array<u16>) {
    if !RACE_RATE_AUDIO {
        return;
    }
    let position = unsafe { motion.as_ptr().add(18).as_u16_array() };
    let gain = (range_gain(position) * 6) >> 3;
    let mut other = OTHER_ENGINE.as_array();
    if other[1u16] == 0 || other[3u16] == owner || gain > other[1u16] + 2 {
        other[3u16] = owner;
        other_event(
            rate_control::engine_frequency(fix32::load_words(drive, 16)),
            gain,
        );
    }
}
pub fn remote_cue(weapon: u16, value: u16) {
    if !RACE_RATE_AUDIO || weapon == 8 || value == 0 {
        return;
    }
    let kind = if weapon == 1 || weapon == 2 {
        1u16
    } else if weapon == 3 {
        3u16
    } else if weapon == 5 {
        4u16
    } else if weapon == 7 {
        5u16
    } else {
        2u16
    };
    if REMOTE_FIRE.as_array()[0u16] == 0 || value > REMOTE_FIRE.as_array()[1u16] {
        REMOTE_FIRE.as_array()[0u16] = FIRE_CLIPS.as_array()[kind];
        REMOTE_FIRE.as_array()[1u16] = value;
    }
}
pub fn remote_fire(weapon: u16, position: Array<u16>) {
    remote_cue(weapon, (range_gain(position) * 7) >> 3);
}

pub fn flap_level(value: u16) {
    if RACE_RATE_STREAM && value > BIRD_EVENT.as_array()[0u16] {
        BIRD_EVENT.as_array()[0u16] = value;
    }
}
pub fn flap_at(position: Array<u16>) {
    flap_level((range_gain(position) * 5) >> 3);
}
