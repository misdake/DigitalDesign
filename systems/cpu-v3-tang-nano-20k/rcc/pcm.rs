//! Display PCM. One continuous voice and three one-page effects.
use crate::dsl_rt::*;

// Display channel 5 is a one-command mailbox across the two clock domains.
fn pcm_gain(track: u16, left: u16, right: u16) {
    while dev_recv(3, 7) & 1 != 0 {}
    dev_send(3, 5, (track << 12) | (right << 6) | left);
}

// All four voices issue DMA even at zero gain. Share one read-only silent page.
pub fn pcm_start(first: u16, silence: u16) -> Score {
    dev_send(3, 6, first);
    pcm_gain(0, 63, 63);
    let mut voice = 1u16;
    while voice < 4 {
        dev_send(3, 6, (voice << 10) | silence);
        pcm_gain(voice, 63, 63);
        voice += 1;
    }
    while dev_recv(3, 7) & 1 != 0 {}
    dev_send(3, 7, 1);
    Score {
        next: 1,
        effects: 0,
        silence: silence,
    }
}

pub struct Score {
    silence: u16,
    next: u16,
    effects: u16,
}

// Voice zero has one pending slot. Keep the cursor until that slot is free.
pub fn pcm_ready() -> bool {
    dev_recv(3, 7) & 4 == 0
}

// The caller owns the page until the following page becomes active.
pub fn pcm_enqueue(page: u16) {
    dev_send(3, 6, page);
}

// Static score spans two banks. The first page was queued by pcm_start().
pub fn pcm_stream(sound: &mut Score, intro: u16, split: u16, rest: u16, pages: u16) {
    if !pcm_ready() {
        return;
    }
    let page = if sound.next < split {
        intro + sound.next
    } else {
        rest + (sound.next - split)
    };
    pcm_enqueue(page);
    sound.next += 1;
    if sound.next == pages {
        sound.next = 0;
    }
}

// Each free slot either accepts a new strike or silences a finished one.
// Never wait for a page boundary on the input path.
pub fn pcm_play_cue(sound: &mut Score, mut cue: u16) {
    if cue == 0 && sound.effects == 0 {
        return;
    }
    let busy = dev_recv(3, 7);
    let mut voice = 1u16;
    while voice < 4 {
        let bit = 4 << voice;
        if busy & bit == 0 {
            if cue != 0 {
                dev_send(3, 6, (voice << 10) | cue);
                sound.effects |= bit;
                cue = 0;
            } else if sound.effects & bit != 0 {
                dev_send(3, 6, (voice << 10) | sound.silence);
                sound.effects &= 65535 ^ bit;
            }
        }
        voice += 1;
    }
}
