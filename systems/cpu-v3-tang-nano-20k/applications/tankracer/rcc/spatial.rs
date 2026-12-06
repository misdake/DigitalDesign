//! Original 8x8 mutable memberships over caller-owned ordered ID rows.
use crate::dsl_rt::*;
use crate::{attitude, integer, object_query, ordered};
pub struct Cell {
    pub x: i16,
    pub z: u16,
    pub present: bool,
}
pub struct Insert {
    pub status: u16,
    pub cell: Cell,
}
pub struct Grid {
    // 65535 selects CPU arrays; otherwise origin/items/ranges share DSEG3.
    pub page: u16,
    pub origin: Array<u16>,
    pub shift_x: u16,
    pub shift_z: u16,
    pub items: Array<u16>,
    // Per cell: word offset, live ID count, ID capacity.
    pub ranges: Array<u16>,
}
fn n(v: i16) -> fix32 {
    integer::from_i16(v)
}
pub fn select(grid: &Grid) -> u16 {
    let saved = read_dseg_page(3);
    if grid.page != 65535 && grid.page != saved {
        unsafe {
            write_dseg_page(3, grid.page);
        }
    }
    saved
}
// A returned list borrows the selected page until its caller finishes reading.
pub fn list(grid: &Grid, index: u16) -> ordered::List {
    ordered::List {
        items: unsafe {
            grid.items
                .as_ptr()
                .add(grid.ranges[index * 3] as i16)
                .as_u16_array()
        },
        count: grid.ranges[index * 3 + 1],
        capacity: grid.ranges[index * 3 + 2],
    }
}
fn count(grid: &mut Grid, index: u16, value: u16) {
    let mut ranges = grid.ranges;
    ranges[index * 3 + 1] = value;
}
pub fn candidates(grid: &Grid, start: Array<u16>) -> ordered::List {
    select(grid);
    let index = object_query::cell(start, grid.origin, grid.shift_x, grid.shift_z);
    list(grid, index)
}
pub fn insert(
    grid: &mut Grid,
    id: fix32,
    position: Array<u16>,
    shape_present: bool,
    shape_radius: u16,
) -> Insert {
    let saved = select(grid);
    let result = insert_cells(grid, id, position, shape_present, shape_radius);
    if grid.page != 65535 && saved != grid.page {
        unsafe {
            write_dseg_page(3, saved);
        }
    }
    result
}
fn insert_cells(
    grid: &mut Grid,
    id: fix32,
    position: Array<u16>,
    shape_present: bool,
    shape_radius: u16,
) -> Insert {
    let center = object_query::cell(position, grid.origin, grid.shift_x, grid.shift_z);
    let mut result = Insert {
        status: 0,
        cell: Cell {
            x: (center & 7) as i16,
            z: center >> 3,
            present: true,
        },
    };
    let x = result.cell.x;
    let z = result.cell.z as i16;
    let mut radius = n(5632);
    if shape_present {
        radius = fmul_lo32(fix32::from_words(shape_radius, 0) + n(352), n(16));
    }
    let px = attitude::get(position, 0);
    let pz = attitude::get(position, 2);
    let min_x = px - radius;
    let max_x = px + radius;
    let min_z = pz - radius;
    let max_z = pz + radius;
    let width = integer::shl(n(1), grid.shift_x);
    let height = integer::shl(n(1), grid.shift_z);
    // The same three columns are tested once for all intersecting rows.
    let first_col = x - 1;
    let mut col = first_col;
    let mut left = attitude::get(grid.origin, 0) + fmul_lo32(n(col), width);
    let mut bit = 1u16;
    let mut columns = 0u16;
    while col <= x + 1 {
        if col >= 0 && col < 8 && min_x < left + width && max_x > left {
            columns |= bit;
        }
        col += 1;
        left = left + width;
        bit <<= 1;
    }

    if columns == 0 {
        return result;
    }
    let mut row = z - 1;
    let mut lower = attitude::get(grid.origin, 1) + fmul_lo32(n(row), height);
    while row <= z + 1 {
        if row >= 0 && row < 8 && min_z < lower + height && lower < max_z {
            col = first_col;
            let mut selected = columns;
            while selected != 0 {
                if selected & 1 != 0 {
                    let index = col as u16 + (row as u16) * 8;
                    let mut target = list(grid, index);
                    let status = ordered::prepend(&mut target, id);
                    count(grid, index, target.count);
                    if status != 0 {
                        result.status = status;
                        return result;
                    }
                }
                col += 1;
                selected >>= 1;
            }
        }
        row += 1;
        lower = lower + height;
    }
    result
}
pub fn remove(grid: &mut Grid, id: fix32, cell: &Cell, limit: fix32) -> u16 {
    if limit == n(0) {
        return 2;
    }
    if !cell.present {
        return 0;
    }
    let saved = select(grid);
    let status = remove_cells(grid, id, cell, limit);
    if grid.page != 65535 && saved != grid.page {
        unsafe {
            write_dseg_page(3, saved);
        }
    }
    status
}
fn remove_cells(grid: &mut Grid, id: fix32, cell: &Cell, limit: fix32) -> u16 {
    let x = n(cell.x);
    let z = fix32::from_words(cell.z, 0);
    let mut row = z - n(1);
    while row <= z + n(1) {
        if row >= n(0) && row < n(8) {
            let mut col = x - n(1);
            while col <= x + n(1) {
                if col >= n(0) && col < n(8) {
                    let index = col.lo_bits() + row.lo_bits() * 8;
                    let mut target = list(grid, index);
                    let status = ordered::remove_first(&mut target, id, limit);
                    count(grid, index, target.count);
                    if status != 0 {
                        return status;
                    }
                }
                col = col + n(1);
            }
        }
        row = row + n(1);
    }
    0
}
