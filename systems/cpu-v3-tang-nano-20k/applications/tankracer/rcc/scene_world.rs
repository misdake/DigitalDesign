//! Live collider geometry and ordered memberships shared by updates and queries.
use crate::dsl_rt::*;
use crate::{attitude, integer, lifecycle, object_query, ordered, spatial};
pub const DYNAMIC_ROWS: u16 = 215;
pub struct Runtime {
    pub ticks: lifecycle::Ticks,
    pub slot: Array<u16>,
    pub seed: Array<u16>,
    pub queues: lifecycle::Queues,
    pub ordinary: ordered::List,
    pub special: ordered::List,
}
pub struct World {
    // Contiguous 60-word collider rows, with the object_query::Collider layout.
    pub colliders: Array<u16>,
    // 16 words per object: class, weight, threshold, activity, flags (i32),
    // followed by the six signed mesh bounds (i16). Methods mutate these rows.
    pub properties: Array<u16>,
    pub count: u16,
    // Fixed rows retain their existing addresses. Appended rows occupy one
    // 32-KiB bank in global-ID order: collider[60], properties[16].
    pub fixed_count: u16,
    pub dynamic_page: u16,
    pub dynamic_capacity: u16,
    pub grid: spatial::Grid,
    pub deformables: ordered::List,
}
fn transfer(
    world: &World,
    index: u16,
    data: Array<u16>,
    first: u16,
    count: u16,
    write: bool,
) -> bool {
    if index >= world.count {
        return false;
    }
    let mut row = world.colliders;
    let mut offset = 0u16;
    let mut saved = 0u16;
    let mut dynamic = false;
    if index >= world.fixed_count {
        let local = index - world.fixed_count;
        if local >= world.dynamic_capacity || local >= DYNAMIC_ROWS {
            return false;
        }
        saved = read_dseg_page(3);
        dynamic = true;
        if saved != world.dynamic_page {
            unsafe {
                write_dseg_page(3, world.dynamic_page);
            }
        }
        row = unsafe { Ptr::from_addr(0xc000).as_u16_array() };
        offset = local * 76 + first;
    } else if first >= 60 {
        row = world.properties;
        offset = index * 16 + (first - 60);
    } else {
        offset = index * 60 + first;
    }
    let words = unsafe { row.as_ptr().add(offset as i16).as_u16_array() };
    if write {
        copy_words(words, data, count);
    } else {
        copy_words(data, words, count);
    }
    if dynamic && read_dseg_page(3) != saved {
        unsafe {
            write_dseg_page(3, saved);
        }
    }
    true
}

fn copy_words(mut destination: Array<u16>, source: Array<u16>, count: u16) {
    let from = source.as_ptr().addr() & 16383;
    let to = destination.as_ptr().addr() & 16383;
    let mut i = 0u16;
    // Distinct virtual windows can map the same page. Retain forward word
    // copies when a destination can overwrite a later source word.
    if count >= 8
        && from <= 16384 - count
        && to <= 16384 - count
        && (to <= from || to - from >= count)
    {
        while count - i >= 8 {
            vec4::store_words(destination, i, vec4::load_words(source, i));
            i += 8;
        }
    }
    while i < count {
        destination[i] = source[i];
        i += 1;
    }
}
pub fn load_collider(world: &World, index: u16, out: Array<u16>) -> bool {
    transfer(world, index, out, 0, 60, false)
}
// Route targets need the center while the collider bank is mapped.
pub fn load_collider_position(world: &World, index: u16, out: Array<u16>) -> bool {
    if index >= world.count { return false; }
    if index < world.fixed_count {
        vec3::store_words(out, 0, vec3::load_words(world.colliders, index * 60 + 2));
        return true;
    }
    transfer(world, index, out, 2, 6, false)
}
// Position-only ticks publish their basis after the actor has finished.
pub fn update_collider_basis(world: &World, index: u16) -> bool {
    if index >= world.count {
        return false;
    }
    let mut row = world.colliders;
    let mut offset = index * 60;
    let mut saved = 0u16;
    let dynamic = index >= world.fixed_count;
    if dynamic {
        let local = index - world.fixed_count;
        if local >= world.dynamic_capacity || local >= DYNAMIC_ROWS {
            return false;
        }
        saved = read_dseg_page(3);
        if saved != world.dynamic_page {
            unsafe { write_dseg_page(3, world.dynamic_page) };
        }
        row = unsafe { Ptr::from_addr(0xc000).as_u16_array() };
        offset = local * 76;
    }
    let raw = unsafe { row.as_ptr().add(offset as i16).as_u16_array() };
    let basis = unsafe { raw.as_ptr().add(8).as_u16_array() };
    let external = unsafe { raw.as_ptr().add(26).as_u16_array() };
    if attitude::get(raw, 29) == fix32::zero() {
        copy_words(external, basis, 18);
    } else {
        copy_words(basis, external, 18);
    }
    attitude::put(raw, 29, fix32::from_words(1, 0));
    if dynamic && saved != world.dynamic_page {
        unsafe { write_dseg_page(3, saved) };
    }
    true
}

// Snapshot XYZ and the low radius word before switching to the spatial grid.
pub fn load_collider_placement(world: &World, index: u16, mut out: Array<u16>) -> bool {
    if index >= world.count {
        return false;
    }
    let mut words = world.colliders;
    let mut saved = world.dynamic_page;
    let first = if index < world.fixed_count {
        index * 60
    } else {
        let local = index - world.fixed_count;
        if local >= world.dynamic_capacity || local >= DYNAMIC_ROWS {
            return false;
        }
        saved = read_dseg_page(3);
        if saved != world.dynamic_page {
            unsafe { write_dseg_page(3, world.dynamic_page) };
        }
        words = unsafe { Ptr::from_addr(0xc000).as_u16_array() };
        local * 76
    };
    vec3::store_words(out, 0, vec3::load_words(words, first + 2));
    out[6u16] = words[first + 56];
    if saved != world.dynamic_page {
        unsafe { write_dseg_page(3, saved) };
    }
    true
}
pub fn store_collider(world: &World, index: u16, data: Array<u16>) -> bool {
    transfer(world, index, data, 0, 60, true)
}
// XYZ occupies words 2..8 of a collider. Position must stay mapped across the write.
pub fn store_collider_position(world: &World, index: u16, position: Array<u16>) -> bool {
    transfer(world, index, position, 2, 6, true)
}
pub fn reset_collider_orientation(world: &World, index: u16) -> bool {
    // Both bases are contiguous. The external flag is in the collider tail.
    let identity: Buf<u16, 36> = Buf::new([
        4096, 0, 0, 0, 0, 0, 0, 0, 4096, 0, 0, 0, 0, 0, 0, 0, 4096, 0,
        4096, 0, 0, 0, 0, 0, 0, 0, 4096, 0, 0, 0, 0, 0, 0, 0, 4096, 0,
    ]);
    let external: Buf<u16, 2> = Buf::new([1, 0]);
    transfer(world, index, identity.as_array(), 8, 36, true)
        && transfer(world, index, external.as_array(), 58, 2, true)
}
pub fn load_properties(world: &World, index: u16, out: Array<u16>) -> bool {
    transfer(world, index, out, 60, 16, false)
}
pub fn store_properties(world: &World, index: u16, data: Array<u16>) -> bool {
    transfer(world, index, data, 60, 16, true)
}
// Source order selects the first hit. Every candidate reads current geometry;
// moving, rotating or removing an earlier object is visible to the next query.
pub fn query(world: &World, q: &object_query::Query, out: &mut object_query::Hit) -> u16 {
    spatial::select(&world.grid);
    let mut row = ordered::List {
        items: world.deformables.items,
        count: world.deformables.count,
        capacity: world.deformables.capacity,
    };
    if !q.deformable {
        row = spatial::candidates(&world.grid, q.start);
    }
    if row.count == 0 {
        return 0;
    }
    let delta: Buf<u16, 6> = Buf::new([0; 6]);
    let d = delta.as_array();
    let segment = vec3::load_words(q.end, 0) - vec3::load_words(q.start, 0);
    vec3::store_words(d, 0, segment);
    let length = integer::distance_xyz(segment.x(), segment.y(), segment.z());
    let mut collider = object_query::collider_zero();
    let raw = unsafe { view_of(&mut collider).as_ptr().as_u16_array() };
    let mut i = 0u16;
    while i < row.count {
        let id = attitude::get(row.items, i);
        if id.hi_bits() != 0 || id.lo_bits() >= world.count {
            return 4;
        }
        let index = id.lo_bits();
        let mut status = 0u16;
        if index < world.fixed_count {
            // The fixed rows use Collider's 60-word layout. Narrow phase only
            // reads the row and keeps its mapping, so borrow the resident data.
            let colliders: Array<object_query::Collider> = unsafe {
                world
                    .colliders
                    .as_ptr()
                    .as_array::<object_query::Collider>()
            };
            status = object_query::obstacle_candidate(&colliders[index], index, q, out, d, length);
        } else {
            // Dynamic rows borrow DSEG3, where the candidate list also lives.
            // Keep this snapshot until the narrow phase returns to that list.
            if !load_collider(world, index, raw) {
                return 4;
            }
            status = object_query::obstacle_candidate(&collider, index, q, out, d, length);
        }
        if status != 0 {
            return status;
        }
        i += 1;
    }
    0
}
// Pose publication writes the corresponding row in world.colliders.
// Call spatial::remove/insert at the original method's membership boundaries.
