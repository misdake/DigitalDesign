//! Caller-owned ordered IDs, with a compact layout for validated live IDs.
use crate::dsl_rt::*;
use crate::{attitude, integer};
pub struct List {
    pub items: Array<u16>,
    pub count: u16,
    // The high bit selects one word per ID; existing wide lists use two.
    pub capacity: u16,
}
const PACKED_IDS: u16 = 0x8000;
pub fn packed(items: Array<u16>, count: u16, capacity: u16) -> List {
    List {
        items,
        count,
        capacity: capacity | PACKED_IDS,
    }
}
#[inline]
pub fn is_packed(list: &List) -> bool {
    list.capacity & PACKED_IDS != 0
}
#[inline]
pub fn get(list: &List, index: u16) -> fix32 {
    if is_packed(list) {
        fix32::from_words(list.items[index], 0)
    } else {
        attitude::get(list.items, index)
    }
}
/// Remove every occurrence of an ID while preserving the other entries' order.
pub fn retain_except(list: &mut List, id: fix32) {
    let packed = is_packed(list);
    let high = id.hi_bits();
    if packed && high != 0 {
        return;
    }
    let low = id.lo_bits();
    let stride = if packed { 1 } else { 2 };
    let end = list.count * stride;
    let mut items = list.items;
    let mut from = 0u16;
    // Most removals miss. Leave the prefix in place and only compact
    // the suffix after the first match.
    while from < end {
        if items[from] == low && (packed || items[from + 1] == high) {
            break;
        }
        from += stride;
    }
    if from == end {
        return;
    }
    let mut to = from;
    from += stride;
    while from < end {
        let found = items[from] == low && (packed || items[from + 1] == high);
        if !found {
            items[to] = items[from];
            if !packed {
                items[to + 1] = items[from + 1];
            }
            to += stride;
        }
        from += stride;
    }
    list.count = if packed { to } else { to >> 1 };
}
pub struct Found {
    pub status: u16,
    pub index: u16,
    pub found: bool,
}
fn n(v: i16) -> fix32 {
    integer::from_i16(v)
}
// Status: 0 success, 2 invalid work limit, 3 work limit, 4 storage capacity.
pub fn find(list: &List, id: fix32, limit: fix32) -> Found {
    let mut result = Found {
        status: 0,
        index: 0,
        found: false,
    };
    if limit == n(0) {
        result.status = 2;
        return result;
    }
    let mut i = 0u16;
    let packed = is_packed(list);
    let low = id.lo_bits();
    let fits = id.hi_bits() == 0;
    let mut end = list.count;
    if limit.hi_bits() == 0 && limit.lo_bits() < end {
        end = limit.lo_bits();
    }
    while i < end {
        let matches = if packed {
            fits && list.items[i] == low
        } else {
            attitude::get(list.items, i) == id
        };
        if matches {
            result.index = i;
            result.found = true;
            return result;
        }
        i += 1;
    }
    if end < list.count {
        result.status = 3;
        return result;
    }
    result.index = list.count;
    if limit.hi_bits() == 0 && list.count >= limit.lo_bits() {
        result.status = 3;
    }
    result
}
pub fn append(list: &mut List, id: fix32) -> u16 {
    let packed = is_packed(list);
    if list.count == list.capacity & 0x7fff || (packed && id.hi_bits() != 0) {
        return 4;
    }
    if packed {
        let mut items = list.items;
        items[list.count] = id.lo_bits();
    } else {
        attitude::put(list.items, list.count, id);
    }
    list.count += 1;
    0
}
pub fn prepend(list: &mut List, id: fix32) -> u16 {
    let packed = is_packed(list);
    if list.count == list.capacity & 0x7fff || (packed && id.hi_bits() != 0) {
        return 4;
    }
    let mut i = list.count;
    let mut items = list.items;
    if packed {
        while i > 0 {
            items[i] = items[i - 1];
            i -= 1;
        }
        items[0u16] = id.lo_bits();
    } else {
        while i > 0 {
            attitude::put(items, i, attitude::get(items, i - 1));
            i -= 1;
        }
        attitude::put(items, 0, id);
    }
    list.count += 1;
    0
}
pub fn remove_at(list: &mut List, index: u16) {
    let mut i = index;
    let mut items = list.items;
    if is_packed(list) {
        while i + 1 < list.count {
            items[i] = items[i + 1];
            i += 1;
        }
    } else {
        while i + 1 < list.count {
            attitude::put(items, i, attitude::get(items, i + 1));
            i += 1;
        }
    }
    list.count -= 1;
}
pub fn remove_first(list: &mut List, id: fix32, limit: fix32) -> u16 {
    let found = find(list, id, limit);
    if found.status != 0 {
        return found.status;
    }
    if found.found {
        remove_at(list, found.index);
    }
    0
}
