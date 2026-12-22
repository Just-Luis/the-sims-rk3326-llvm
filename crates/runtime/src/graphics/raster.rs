//! Legacy packed-surface clipping/copy/fill pipeline, adapted to owned pixel slices.
use super::*;
#[derive(Clone, Copy)]
pub(super) struct Rect {
    pub left: i32,
    pub top: i32,
    right: i32,
    bottom: i32,
}
impl Rect {
    pub fn width(self) -> u32 {
        (i64::from(self.right) - i64::from(self.left)).max(0) as u32
    }
    pub fn height(self) -> u32 {
        (i64::from(self.bottom) - i64::from(self.top)).max(0) as u32
    }
    pub fn within(self, w: u32, h: u32) -> bool {
        self.left >= 0
            && self.top >= 0
            && self.right >= self.left
            && self.bottom >= self.top
            && self.right as u32 <= w
            && self.bottom as u32 <= h
    }
    fn clipped(self, s: &Surface) -> Self {
        Self {
            left: self.left.max(0),
            top: self.top.max(0),
            right: self.right.min(s.width as i32),
            bottom: self.bottom.min(s.height as i32),
        }
    }
    fn empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }
}
pub(super) fn rectangle<M: GuestMemory>(
    p: &Process<M>,
    address: u32,
    w: u32,
    h: u32,
) -> Result<Rect> {
    if address == 0 {
        return Ok(Rect {
            left: 0,
            top: 0,
            right: w as i32,
            bottom: h as i32,
        });
    }
    let mut bytes = [0; 16];
    p.read(address, &mut bytes)?;
    let word = |i| i32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    Ok(Rect {
        left: word(0),
        top: word(4),
        right: word(8),
        bottom: word(12),
    })
}
#[derive(Clone, Copy)]
struct SliceMeta {
    pitch: u32,
    bytes: usize,
    format: format::Format,
}

impl Graphics {
    pub(super) fn blit<M: GuestMemory>(
        &mut self,
        p: &mut Process<M>,
        name: &str,
        a: &[u32],
    ) -> Result<u32> {
        let fast = name == "Surface_BltFast";
        let strict = name != "Surface_BltBatch";
        let source_id = if fast { a[3] } else { a[2] };
        if !self.lazy_unlock {
            self.sync_surface_from_guest(p, a[0])?;
            if source_id != 0 && source_id != a[0] {
                self.sync_surface_from_guest(p, source_id)?;
            }
        }
        let dest = &self.surfaces[&a[0]];
        let source_ref = self.surfaces.get(&source_id);
        let (dr, sr, flags, fx) = if fast {
            let Some(source) = source_ref else {
                return Ok(INVALID);
            };
            let sr = rectangle(p, a[4], source.width, source.height)?;
            let Some(right) = a[1].checked_add(sr.width()).filter(|&v| v <= dest.width) else {
                return Ok(0x88760096);
            };
            let Some(bottom) = a[2].checked_add(sr.height()).filter(|&v| v <= dest.height) else {
                return Ok(0x88760096);
            };
            let flags =
                if a[5] & 1 != 0 { 0x8000 } else { 0 } | if a[5] & 2 != 0 { 0x2000 } else { 0 };
            (
                Rect {
                    left: a[1] as i32,
                    top: a[2] as i32,
                    right: right as i32,
                    bottom: bottom as i32,
                },
                sr,
                flags,
                0,
            )
        } else {
            let mut dr = rectangle(p, a[1], dest.width, dest.height)?;
            let mut sr = if a[3] == 0 {
                dr
            } else {
                rectangle(p, a[3], 0, 0)?
            };
            if strict && (a[1] != 0 && dr.empty() || a[3] != 0 && sr.empty()) {
                return Ok(0x88760096);
            }
            if !strict && dr.empty() {
                dr = rectangle(p, 0, dest.width, dest.height)?;
            }
            if !strict && sr.empty() {
                sr = dr;
            }
            (dr, sr, a[4], a[5])
        };
        let flags = match blit_flags::validate(p, dest, source_ref, flags, fx)? {
            Ok(flags) => flags,
            Err(error) => return Ok(if fast { 0 } else { error }),
        };
        let fill = flags & (0x400 | 0x2000000) != 0;
        let color = if fill && fx != 0 {
            read_u32(p, fx.checked_add(80).ok_or(Error::InvalidRange)?)?
        } else {
            0
        };
        let source_key = if flags & 0x8000 != 0 {
            source_ref.and_then(|s| s.source_key.map(|key| key.0))
        } else if flags & 0x10000 != 0 && fx != 0 {
            Some(read_u32(p, fx.checked_add(92).ok_or(Error::InvalidRange)?)?)
        } else {
            None
        };
        let destination_key = if flags & 0x2000 != 0 {
            dest.destination_key.map(|key| key.0)
        } else {
            None
        };
        let palette_info = source_ref
            .filter(|s| s.format.bits == 8)
            .and_then(|s| self.palettes.get(&s.palette))
            .map(|p| (p.entries, p.rgb565_lut_or_build()));
        let palette = palette_info.as_ref().map(|(entries, _)| *entries);
        let palette_lut = palette_info.as_ref().map(|(_, lut)| lut);
        let dr = dr.clipped(dest);
        let sr = if fill {
            dr
        } else {
            sr.clipped(source_ref.unwrap())
        };
        let width = dr.width().min(sr.width());
        let height = dr.height().min(sr.height());
        if width == 0 || height == 0 {
            return Ok(0);
        }
        let dest_primary = dest.primary;

        if self.lazy_unlock
            && !fill
            && source_id == a[0]
            && source_key.is_none()
            && destination_key.is_none()
        {
            if dr.left == sr.left && dr.top == sr.top {
                return Ok(0);
            }
            let dest_meta = SliceMeta {
                pitch: dest.pitch,
                bytes: dest.format.bytes() as usize,
                format: dest.format,
            };
            let dest_guest = dest.guest_pixels;
            let dest_len = dest.pixels.len();
            let dest_in_guest = !dest_primary && dest_guest != 0 && !dest.host_pixels_current;
            if dest_in_guest {
                if let Some(dst_slice) = p.slice_mut(dest_guest, dest_len) {
                    self_blit_slice(dst_slice, dest_meta, (dr, sr), (width, height));
                    return Ok(0);
                }
            } else {
                if dest_primary {
                    self.frame = None;
                }
                let dest_mut = self.surfaces.get_mut(&a[0]).unwrap();
                self_blit_slice(dest_mut.pixels_mut(), dest_meta, (dr, sr), (width, height));
                return Ok(0);
            }
        }

        if self.lazy_unlock && (fill || source_id != a[0]) {
            let dest_meta = SliceMeta {
                pitch: dest.pitch,
                bytes: dest.format.bytes() as usize,
                format: dest.format,
            };
            let dest_guest = dest.guest_pixels;
            let dest_len = dest.pixels.len();
            let dest_in_guest = !dest_primary && dest_guest != 0 && !dest.host_pixels_current;
            if fill {
                if dest_in_guest {
                    if let Some(dst_slice) = p.slice_mut(dest_guest, dest_len) {
                        fill_slices(dst_slice, dest_meta, dr, (width, height), color);
                        return Ok(0);
                    }
                }
            } else if let Some(src) = source_ref {
                let src_meta = SliceMeta {
                    pitch: src.pitch,
                    bytes: src.format.bytes() as usize,
                    format: src.format,
                };
                let src_guest = src.guest_pixels;
                let src_len = src.pixels.len();
                let src_in_guest = src_guest != 0 && !src.host_pixels_current;
                if dest_in_guest && !src_in_guest {
                    if let Some(dst_slice) = p.slice_mut(dest_guest, dest_len) {
                        blit_slices(
                            dst_slice,
                            dest_meta,
                            &src.pixels,
                            src_meta,
                            (dr, sr),
                            (width, height),
                            (source_key, destination_key),
                            palette.as_ref(),
                            palette_lut,
                        );
                        return Ok(0);
                    }
                } else if dest_in_guest && src_in_guest {
                    if let Some((dst_slice, src_slice)) =
                        p.slices_mut_pair(dest_guest, dest_len, src_guest, src_len)
                    {
                        blit_slices(
                            dst_slice,
                            dest_meta,
                            src_slice,
                            src_meta,
                            (dr, sr),
                            (width, height),
                            (source_key, destination_key),
                            palette.as_ref(),
                            palette_lut,
                        );
                        return Ok(0);
                    }
                } else if !dest_in_guest && src_in_guest {
                    if let Some(src_slice) = p.slice(src_guest, src_len) {
                        if dest_primary {
                            self.frame = None;
                        }
                        let dest_mut = self.surfaces.get_mut(&a[0]).unwrap();
                        let dst_slice = dest_mut.pixels_mut();
                        blit_slices(
                            dst_slice,
                            dest_meta,
                            src_slice,
                            src_meta,
                            (dr, sr),
                            (width, height),
                            (source_key, destination_key),
                            palette.as_ref(),
                            palette_lut,
                        );
                        return Ok(0);
                    }
                }
            }
        }

        if self.lazy_unlock {
            self.sync_surface_from_guest(p, a[0])?;
            if source_id != 0 && source_id != a[0] {
                self.sync_surface_from_guest(p, source_id)?;
            }
        }
        // Release any unconsumed pending frame referencing the primary surface so
        // `Rc::strong_count` drops to 1 and `dest.pixels_mut()` mutates in-place
        // without a 960 KiB `Rc::make_mut` clone on every dirty-rect blit.
        if dest_primary {
            self.frame = None;
        }
        // Extract lightweight source metadata + Rc handle instead of cloning the full `Surface` struct.
        let src_snap = if !fill {
            self.surfaces.get(&source_id).map(|s| {
                (
                    Rc::clone(&s.pixels),
                    SliceMeta {
                        pitch: s.pitch,
                        bytes: s.format.bytes() as usize,
                        format: s.format,
                    },
                    s.width,
                    s.height,
                )
            })
        } else {
            None
        };
        let dest = self.surfaces.get_mut(&a[0]).unwrap();
        copy_pixels_fast(
            dest,
            src_snap.as_ref(),
            (dr, sr),
            (width, height),
            fill.then_some(color),
            (source_key, destination_key),
            palette.as_ref(),
            palette_lut,
        );
        Ok(0)
    }
    pub(super) fn blit_batch<M: GuestMemory>(
        &mut self,
        p: &mut Process<M>,
        a: &[u32],
    ) -> Result<u32> {
        for index in 0..a[2].min(1024) {
            let pointer = a[1].checked_add(index * 20).ok_or(Error::InvalidRange)?;
            let mut bytes = [0; 20];
            p.read(pointer, &mut bytes)?;
            let words: [u32; 5] = std::array::from_fn(|i| {
                u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
            });
            let result = self.blit(
                p,
                "Surface_BltBatch",
                &[a[0], words[0], words[1], words[2], words[3], words[4]],
            )?;
            if result != 0 {
                return Ok(result);
            }
        }
        self.present(a[0])?;
        Ok(0)
    }
}
#[cfg(test)]
fn copy_pixels(
    dest: &mut Surface,
    source: Option<&Surface>,
    rects: (Rect, Rect),
    size: (u32, u32),
    fill: Option<u32>,
    keys: (Option<u32>, Option<u32>),
    palette: Option<&[[u8; 4]; 256]>,
) {
    let snap = source.map(|s| {
        (
            Rc::clone(&s.pixels),
            SliceMeta {
                pitch: s.pitch,
                bytes: s.format.bytes() as usize,
                format: s.format,
            },
            s.width,
            s.height,
        )
    });
    copy_pixels_fast(dest, snap.as_ref(), rects, size, fill, keys, palette, None);
}

#[allow(clippy::too_many_arguments)]
fn copy_pixels_fast(
    dest: &mut Surface,
    source: Option<&(Rc<Vec<u8>>, SliceMeta, u32, u32)>,
    (dr, sr): (Rect, Rect),
    (width, height): (u32, u32),
    fill: Option<u32>,
    (source_key, destination_key): (Option<u32>, Option<u32>),
    palette: Option<&[[u8; 4]; 256]>,
    palette_lut: Option<&[u16; 256]>,
) {
    // An exact packed-surface copy can retain the source snapshot. Both surfaces
    // detach on later writes, while replace_pixels invalidates the guest copy.
    // Require tight rows so destination padding is never overwritten implicitly.
    // Keep unique destination storage reusable: otherwise sharing can merely move
    // an allocation/copy to the source's next writable Unlock, slowing normal frames.
    if fill.is_none()
        && source_key.is_none()
        && destination_key.is_none()
        && Rc::strong_count(&dest.pixels) > 1
    {
        if let Some((src_pixels, src_meta, src_w, src_h)) = source.filter(|(src_pixels, src_meta, src_w, src_h)| {
            src_meta.format == dest.format
                && (dest.width, dest.height) == (width, height)
                && (*src_w, *src_h) == (width, height)
                && (dr.left, dr.top, sr.left, sr.top) == (0, 0, 0, 0)
                && u64::from(dest.pitch) == u64::from(width) * u64::from(dest.format.bytes())
                && src_meta.pitch == dest.pitch
                && src_pixels.len() as u64 == u64::from(src_meta.pitch) * u64::from(height)
                && dest.pixels.len() == src_pixels.len()
        }) {
            let _ = (src_meta, src_w, src_h);
            dest.replace_pixels(Rc::clone(src_pixels));
            return;
        }
    }
    let dest_meta = SliceMeta {
        pitch: dest.pitch,
        bytes: dest.format.bytes() as usize,
        format: dest.format,
    };
    let pixels = dest.pixels_mut();
    if let Some(color) = fill {
        fill_slices(pixels, dest_meta, dr, (width, height), color);
        return;
    }
    let (src_pixels, src_meta, _, _) = source.unwrap();
    blit_slices(
        pixels,
        dest_meta,
        src_pixels,
        *src_meta,
        (dr, sr),
        (width, height),
        (source_key, destination_key),
        palette,
        palette_lut,
    );
}

fn self_blit_slice(
    pixels: &mut [u8],
    meta: SliceMeta,
    (dr, sr): (Rect, Rect),
    (width, height): (u32, u32),
) {
    let bytes = meta.bytes;
    let pitch = meta.pitch as usize;
    let len = width as usize * bytes;
    let d_x = dr.left as usize * bytes;
    let s_x = sr.left as usize * bytes;
    if dr.left == 0 && sr.left == 0 && len == pitch {
        let total = height as usize * pitch;
        let src0 = sr.top as usize * pitch;
        let dst0 = dr.top as usize * pitch;
        pixels.copy_within(src0..src0 + total, dst0);
        return;
    }
    if dr.top <= sr.top {
        for y in 0..height as usize {
            let src = (sr.top as usize + y) * pitch + s_x;
            let dst = (dr.top as usize + y) * pitch + d_x;
            pixels.copy_within(src..src + len, dst);
        }
    } else {
        for y in (0..height as usize).rev() {
            let src = (sr.top as usize + y) * pitch + s_x;
            let dst = (dr.top as usize + y) * pitch + d_x;
            pixels.copy_within(src..src + len, dst);
        }
    }
}

#[inline]
fn fill_u16_span(dst: &mut [u8], color16: u16) {
    #[cfg(target_arch = "aarch64")]
    {
        use core::arch::aarch64::{vdupq_n_u16, vreinterpretq_u8_u16, vst1q_u8};
        let len = dst.len();
        let mut off = 0usize;
        unsafe {
            let v = vreinterpretq_u8_u16(vdupq_n_u16(color16));
            let ptr = dst.as_mut_ptr();
            while off + 32 <= len {
                vst1q_u8(ptr.add(off), v);
                vst1q_u8(ptr.add(off + 16), v);
                off += 32;
            }
            if off + 16 <= len {
                vst1q_u8(ptr.add(off), v);
                off += 16;
            }
            let b = color16.to_le_bytes();
            while off + 2 <= len {
                *ptr.add(off) = b[0];
                *ptr.add(off + 1) = b[1];
                off += 2;
            }
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let b = color16.to_le_bytes();
        dst.as_chunks_mut::<2>().0.fill(b);
    }
}

fn fill_slices(
    pixels: &mut [u8],
    dest: SliceMeta,
    dr: Rect,
    (width, height): (u32, u32),
    color: u32,
) {
    let bytes = dest.bytes;
    let pitch = dest.pitch as usize;
    let start = dr.top as usize * pitch + dr.left as usize * bytes;
    let len = width as usize * bytes;
    if bytes == 2 && dr.left == 0 && len == pitch {
        let total = height as usize * pitch;
        fill_u16_span(&mut pixels[start..start + total], color as u16);
        return;
    }
    let first = &mut pixels[start..start + len];
    let color_bytes = color.to_le_bytes();
    match bytes {
        1 => first.fill(color_bytes[0]),
        2 => fill_u16_span(first, color as u16),
        3 => first
            .as_chunks_mut::<3>()
            .0
            .fill([color_bytes[0], color_bytes[1], color_bytes[2]]),
        4 => first.as_chunks_mut::<4>().0.fill(color_bytes),
        _ => unreachable!("surface format must contain one to four bytes"),
    }
    if height > 1 {
        let last_end = start + (height as usize - 1) * pitch + len;
        assert!(last_end <= pixels.len());
        let base_ptr = pixels.as_mut_ptr();
        unsafe {
            let src_ptr = base_ptr.add(start);
            for y in 1..height as usize {
                core::ptr::copy_nonoverlapping(src_ptr, src_ptr.add(y * pitch), len);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_slices(
    pixels: &mut [u8],
    dest: SliceMeta,
    src_pixels: &[u8],
    source: SliceMeta,
    (dr, sr): (Rect, Rect),
    (width, height): (u32, u32),
    (source_key, destination_key): (Option<u32>, Option<u32>),
    palette: Option<&[[u8; 4]; 256]>,
    palette_lut: Option<&[u16; 256]>,
) {
    let bytes = dest.bytes;
    let pitch = dest.pitch;
    if source.bytes == bytes && (bytes == 2 || source_key.is_none() && destination_key.is_none()) {
        let len = width as usize * bytes;
        if source_key.is_none() && destination_key.is_none() {
            if dr.left == 0
                && sr.left == 0
                && len == pitch as usize
                && source.pitch == pitch
            {
                let total = height as usize * len;
                let dst0 = dr.top as usize * len;
                let src0 = sr.top as usize * len;
                pixels[dst0..dst0 + total].copy_from_slice(&src_pixels[src0..src0 + total]);
                return;
            }
            let dst_pitch = pitch as usize;
            let src_pitch = source.pitch as usize;
            let dst0 = dr.top as usize * dst_pitch + dr.left as usize * bytes;
            let src0 = sr.top as usize * src_pitch + sr.left as usize * bytes;
            let h = height as usize;
            assert!(dst0 + (h - 1) * dst_pitch + len <= pixels.len());
            assert!(src0 + (h - 1) * src_pitch + len <= src_pixels.len());
            unsafe {
                let mut dst_ptr = pixels.as_mut_ptr().add(dst0);
                let mut src_ptr = src_pixels.as_ptr().add(src0);
                for _ in 0..h {
                    core::ptr::copy_nonoverlapping(src_ptr, dst_ptr, len);
                    dst_ptr = dst_ptr.add(dst_pitch);
                    src_ptr = src_ptr.add(src_pitch);
                }
            }
            return;
        }
        for y in 0..height {
            let dst = (dr.top as usize + y as usize) * pitch as usize + dr.left as usize * bytes;
            let src =
                (sr.top as usize + y as usize) * source.pitch as usize + sr.left as usize * bytes;
            let destination = &mut pixels[dst..dst + len];
            let source_row = &src_pixels[src..src + len];
            if let (Some(skey), None) = (source_key, destination_key) {
                blit_16_src_key(destination, source_row, skey);
            } else {
                for (dst, src) in destination
                    .as_chunks_mut::<2>()
                    .0
                    .iter_mut()
                    .zip(source_row.as_chunks::<2>().0)
                {
                    let value = u32::from(u16::from_le_bytes([src[0], src[1]]));
                    if source_key == Some(value)
                        || destination_key.is_some_and(|key| {
                            u32::from(u16::from_le_bytes([dst[0], dst[1]])) != key
                        })
                    {
                        continue;
                    }
                    dst.copy_from_slice(src);
                }
            }
        }
        return;
    }
    if source.bytes == 1 && bytes == 2 && destination_key.is_none() {
        let fallback_lut;
        let lut: &[u16; 256] = if let Some(cached) = palette_lut {
            cached
        } else if let Some(pal) = palette {
            fallback_lut = entries_to_rgb565_lut(pal);
            &fallback_lut
        } else {
            &GRAYSCALE_8_TO_16_LUT
        };
        let skey = source_key.and_then(|k| u8::try_from(k).ok());
        let src_w = width as usize;
        let dst_len = src_w * 2;
        for y in 0..height as usize {
            let dst = (dr.top as usize + y) * pitch as usize + dr.left as usize * 2;
            let src = (sr.top as usize + y) * source.pitch as usize + sr.left as usize;
            blit_8to16_lut(
                &mut pixels[dst..dst + dst_len],
                &src_pixels[src..src + src_w],
                lut,
                skey,
            );
        }
        return;
    }
    let src_bytes = source.bytes;
    for y in 0..height {
        for x in 0..width {
            let offset =
                ((dr.top as u32 + y) * pitch + (dr.left as u32 + x) * bytes as u32) as usize;
            if destination_key.is_some_and(|key| {
                let old = pixels[offset..offset + bytes]
                    .iter()
                    .enumerate()
                    .fold(0, |value, (i, &byte)| value | u32::from(byte) << (i * 8));
                old != key
            }) {
                continue;
            }
            let src_off = ((sr.top as u32 + y) * source.pitch
                + (sr.left as u32 + x) * src_bytes as u32) as usize;
            let value = src_pixels[src_off..src_off + src_bytes]
                .iter()
                .enumerate()
                .fold(0, |acc, (i, &byte)| acc | u32::from(byte) << (i * 8));
            if source_key == Some(value) {
                continue;
            }
            let value = convert(value, source.format.bytes(), bytes as u32, palette);
            pixels[offset..offset + bytes].copy_from_slice(&value.to_le_bytes()[..bytes]);
        }
    }
}

#[inline]
fn blit_8to16_lut(destination: &mut [u8], source: &[u8], lut: &[u16; 256], skey: Option<u8>) {
    let pixels = source.len().min(destination.len() / 2);
    let mut i = 0usize;
    if let Some(key) = skey {
        #[cfg(target_arch = "aarch64")]
        {
            use core::arch::aarch64::{vceq_u8, vdup_n_u8, vld1_u8, vmaxv_u8, vminv_u8};
            unsafe {
                let key_v = vdup_n_u8(key);
                let src_ptr = source.as_ptr();
                let dst_ptr = destination.as_mut_ptr();
                while i + 8 <= pixels {
                    let sv = vld1_u8(src_ptr.add(i));
                    let eq = vceq_u8(sv, key_v);
                    if vminv_u8(eq) == 0xff {
                        i += 8;
                        continue;
                    }
                    if vmaxv_u8(eq) == 0 {
                        let lo = u64::from(lut[*src_ptr.add(i) as usize])
                            | (u64::from(lut[*src_ptr.add(i + 1) as usize]) << 16)
                            | (u64::from(lut[*src_ptr.add(i + 2) as usize]) << 32)
                            | (u64::from(lut[*src_ptr.add(i + 3) as usize]) << 48);
                        let hi = u64::from(lut[*src_ptr.add(i + 4) as usize])
                            | (u64::from(lut[*src_ptr.add(i + 5) as usize]) << 16)
                            | (u64::from(lut[*src_ptr.add(i + 6) as usize]) << 32)
                            | (u64::from(lut[*src_ptr.add(i + 7) as usize]) << 48);
                        core::ptr::copy_nonoverlapping(
                            lo.to_le_bytes().as_ptr(),
                            dst_ptr.add(i * 2),
                            8,
                        );
                        core::ptr::copy_nonoverlapping(
                            hi.to_le_bytes().as_ptr(),
                            dst_ptr.add(i * 2 + 8),
                            8,
                        );
                        i += 8;
                        continue;
                    }
                    for k in i..i + 8 {
                        let idx = *src_ptr.add(k);
                        if idx != key {
                            let b = lut[idx as usize].to_le_bytes();
                            *dst_ptr.add(k * 2) = b[0];
                            *dst_ptr.add(k * 2 + 1) = b[1];
                        }
                    }
                    i += 8;
                }
            }
        }
        let key8 = u64::from_ne_bytes([key; 8]);
        while i + 8 <= pixels {
            let chunk = u64::from_ne_bytes(source[i..i + 8].try_into().unwrap());
            if chunk == key8 {
                i += 8;
                continue;
            }
            for k in i..i + 8 {
                let idx = source[k];
                if idx != key {
                    let b = lut[idx as usize].to_le_bytes();
                    destination[k * 2] = b[0];
                    destination[k * 2 + 1] = b[1];
                }
            }
            i += 8;
        }
        while i < pixels {
            let idx = source[i];
            if idx != key {
                let b = lut[idx as usize].to_le_bytes();
                destination[i * 2] = b[0];
                destination[i * 2 + 1] = b[1];
            }
            i += 1;
        }
    } else {
        let src_ptr = source.as_ptr();
        let dst_ptr = destination.as_mut_ptr();
        unsafe {
            while i + 8 <= pixels {
                let lo = u64::from(*lut.get_unchecked(*src_ptr.add(i) as usize))
                    | (u64::from(*lut.get_unchecked(*src_ptr.add(i + 1) as usize)) << 16)
                    | (u64::from(*lut.get_unchecked(*src_ptr.add(i + 2) as usize)) << 32)
                    | (u64::from(*lut.get_unchecked(*src_ptr.add(i + 3) as usize)) << 48);
                let hi = u64::from(*lut.get_unchecked(*src_ptr.add(i + 4) as usize))
                    | (u64::from(*lut.get_unchecked(*src_ptr.add(i + 5) as usize)) << 16)
                    | (u64::from(*lut.get_unchecked(*src_ptr.add(i + 6) as usize)) << 32)
                    | (u64::from(*lut.get_unchecked(*src_ptr.add(i + 7) as usize)) << 48);
                core::ptr::write_unaligned(dst_ptr.add(i * 2).cast::<u64>(), lo.to_le());
                core::ptr::write_unaligned(dst_ptr.add(i * 2 + 8).cast::<u64>(), hi.to_le());
                i += 8;
            }
            while i < pixels {
                let v = *lut.get_unchecked(*src_ptr.add(i) as usize);
                core::ptr::write_unaligned(dst_ptr.add(i * 2).cast::<u16>(), v.to_le());
                i += 1;
            }
        }
    }
}

#[inline]
fn blit_16_src_key(destination: &mut [u8], source: &[u8], skey: u32) {
    if skey > 0xffff {
        destination.copy_from_slice(source);
        return;
    }
    let key16 = skey as u16;
    let pixels = destination.len().min(source.len()) / 2;
    let mut i = 0usize;

    #[cfg(target_arch = "aarch64")]
    {
        use core::arch::aarch64::{
            vandq_u16, vbslq_u16, vceqq_u16, vdupq_n_u16, vld1q_u8, vminvq_u16,
            vreinterpretq_u16_u8, vreinterpretq_u8_u16, vst1q_u8,
        };
        unsafe {
            let key_v = vdupq_n_u16(key16);
            let src_ptr = source.as_ptr();
            let dst_ptr = destination.as_mut_ptr();
            while i + 16 <= pixels {
                let off = i * 2;
                let s0 = vreinterpretq_u16_u8(vld1q_u8(src_ptr.add(off)));
                let s1 = vreinterpretq_u16_u8(vld1q_u8(src_ptr.add(off + 16)));
                let eq0 = vceqq_u16(s0, key_v);
                let eq1 = vceqq_u16(s1, key_v);
                // Keep all-transparent fast-skip (avoids dirtying dst cache lines),
                // but blend opaque/mixed chunks branchlessly to avoid vmaxvq + branch mispredicts on Cortex-A35.
                if vminvq_u16(vandq_u16(eq0, eq1)) == 0xffff {
                    i += 16;
                    continue;
                }
                let d0 = vreinterpretq_u16_u8(vld1q_u8(dst_ptr.add(off)));
                let d1 = vreinterpretq_u16_u8(vld1q_u8(dst_ptr.add(off + 16)));
                vst1q_u8(dst_ptr.add(off), vreinterpretq_u8_u16(vbslq_u16(eq0, d0, s0)));
                vst1q_u8(
                    dst_ptr.add(off + 16),
                    vreinterpretq_u8_u16(vbslq_u16(eq1, d1, s1)),
                );
                i += 16;
            }
            while i + 8 <= pixels {
                let off = i * 2;
                let s = vreinterpretq_u16_u8(vld1q_u8(src_ptr.add(off)));
                let eq = vceqq_u16(s, key_v);
                if vminvq_u16(eq) == 0xffff {
                    i += 8;
                    continue;
                }
                let d = vreinterpretq_u16_u8(vld1q_u8(dst_ptr.add(off)));
                let out = vbslq_u16(eq, d, s);
                vst1q_u8(dst_ptr.add(off), vreinterpretq_u8_u16(out));
                i += 8;
            }
        }
    }
    while i < pixels {
        let off = i * 2;
        let v = u16::from_le_bytes([source[off], source[off + 1]]);
        if v != key16 {
            destination[off] = source[off];
            destination[off + 1] = source[off + 1];
        }
        i += 1;
    }
}

#[cfg(test)]
mod neon_blit_tests {
    use super::{blit_16_src_key, blit_slices, self_blit_slice, Rect, SliceMeta};
    use crate::graphics::format::Format;

    #[test]
    fn blit_16_src_key_matches_scalar_all_cases() {
        let key: u16 = 0xf81f;
        // 55 pixels = 16-px all-key, 16-px no-key, 16-px mixed, 4+3-px mixed tails
        let mut src_px = [0u16; 55];
        for px in &mut src_px[0..16] {
            *px = key;
        }
        for (idx, px) in src_px[16..32].iter_mut().enumerate() {
            *px = 0x1000 + idx as u16;
        }
        for (idx, px) in src_px[32..55].iter_mut().enumerate() {
            *px = if idx % 2 == 0 { key } else { 0x2000 + idx as u16 };
        }
        let dst_init: [u16; 55] = std::array::from_fn(|i| 0x7700 + i as u16);

        let src_bytes: Vec<u8> = src_px.iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut got: Vec<u8> = dst_init.iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut expected = got.clone();
        for i in 0..55 {
            if src_px[i] != key {
                expected[i * 2..i * 2 + 2].copy_from_slice(&src_px[i].to_le_bytes());
            }
        }
        blit_16_src_key(&mut got, &src_bytes, u32::from(key));
        assert_eq!(got, expected);
    }

    #[test]
    fn fast_contiguous_and_8to16_palette_lut_match_reference() {
        let f16 = Format::new(16).unwrap();
        let f8 = Format::new(8).unwrap();
        let dst_meta = SliceMeta {
            pitch: 32,
            bytes: 2,
            format: f16,
        };
        let src16_meta = SliceMeta {
            pitch: 32,
            bytes: 2,
            format: f16,
        };
        let src: Vec<u8> = (0..128u8).map(|v| v.wrapping_mul(3)).collect();
        let mut dst = vec![0u8; 128];
        let full = Rect {
            left: 0,
            top: 0,
            right: 16,
            bottom: 4,
        };
        blit_slices(&mut dst, dst_meta, &src, src16_meta, (full, full), (16, 4), (None, None), None, None);
        assert_eq!(dst, src);

        let mut self_buf = src.clone();
        let up_dst = Rect { left: 0, top: 0, right: 16, bottom: 2 };
        let up_src = Rect { left: 0, top: 1, right: 16, bottom: 3 };
        self_blit_slice(&mut self_buf, src16_meta, (up_dst, up_src), (16, 2));
        assert_eq!(&self_buf[0..64], &src[32..96]);

        let palette: [[u8; 4]; 256] = std::array::from_fn(|i| {
            [
                ((i * 7) & 255) as u8,
                ((i * 13 + 5) & 255) as u8,
                ((i * 29 + 11) & 255) as u8,
                255,
            ]
        });
        let src8_meta = SliceMeta {
            pitch: 16,
            bytes: 1,
            format: f8,
        };
        let src8: Vec<u8> = (0..32u8).map(|v| v.wrapping_mul(9)).collect();
        let sub = Rect { left: 0, top: 0, right: 16, bottom: 2 };
        let mut dst16_unkeyed = vec![0u8; 64];
        blit_slices(
            &mut dst16_unkeyed,
            dst_meta,
            &src8,
            src8_meta,
            (sub, sub),
            (16, 2),
            (None, None),
            Some(&palette),
            None,
        );
        for (i, &idx) in src8.iter().enumerate() {
            let want = super::convert(u32::from(idx), 1, 2, Some(&palette)) as u16;
            let got = u16::from_le_bytes([dst16_unkeyed[i * 2], dst16_unkeyed[i * 2 + 1]]);
            assert_eq!(got, want);
        }

        let mut dst16_keyed = vec![0x55u8; 64];
        let skey = u32::from(src8[3]);
        blit_slices(
            &mut dst16_keyed,
            dst_meta,
            &src8,
            src8_meta,
            (sub, sub),
            (16, 2),
            (Some(skey), None),
            None,
            None,
        );
        for (i, &idx) in src8.iter().enumerate() {
            let got = u16::from_le_bytes([dst16_keyed[i * 2], dst16_keyed[i * 2 + 1]]);
            if u32::from(idx) == skey {
                assert_eq!(got, 0x5555);
            } else {
                let want = super::convert(u32::from(idx), 1, 2, None) as u16;
                assert_eq!(got, want);
            }
        }

        // Misaligned 55-px 8->16bpp test: 16 all-key, 16 no-key, 23 mixed + tail
        let key_u8 = 0xfeu8;
        let mut src55 = [0u8; 55];
        for b in &mut src55[0..16] {
            *b = key_u8;
        }
        for (idx, b) in src55[16..32].iter_mut().enumerate() {
            *b = (idx * 7 + 1) as u8;
        }
        for (idx, b) in src55[32..55].iter_mut().enumerate() {
            *b = if idx % 3 == 0 { key_u8 } else { (idx * 11 + 2) as u8 };
        }
        let lut = super::build_8_to_16_lut(Some(&palette));
        let mut dst55_k = vec![0x33u8; 110];
        super::blit_8to16_lut(&mut dst55_k, &src55, &lut, Some(key_u8));
        for (i, &idx) in src55.iter().enumerate() {
            let got = u16::from_le_bytes([dst55_k[i * 2], dst55_k[i * 2 + 1]]);
            if idx == key_u8 {
                assert_eq!(got, 0x3333);
            } else {
                assert_eq!(got, lut[idx as usize]);
            }
        }
        let mut dst55_u = vec![0u8; 110];
        super::blit_8to16_lut(&mut dst55_u, &src55, &lut, None);
        for (i, &idx) in src55.iter().enumerate() {
            let got = u16::from_le_bytes([dst55_u[i * 2], dst55_u[i * 2 + 1]]);
            assert_eq!(got, lut[idx as usize]);
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/graphics/raster/sharing.rs"]
mod sharing_tests;
#[cfg(test)]
#[inline]
fn build_8_to_16_lut(palette: Option<&[[u8; 4]; 256]>) -> [u16; 256] {
    palette.map_or(GRAYSCALE_8_TO_16_LUT, entries_to_rgb565_lut)
}
fn convert(value: u32, source: u32, dest: u32, palette: Option<&[[u8; 4]; 256]>) -> u32 {
    match (source, dest) {
        (1, 2) | (1, 4) => {
            let index = value as u8;
            let [r, g, b, _] = palette.map_or([index, index, index, 0], |p| p[index as usize]);
            let (r, g, b) = (u32::from(r), u32::from(g), u32::from(b));
            if dest == 2 {
                (r >> 3) << 11 | (g >> 2) << 5 | b >> 3
            } else {
                0xff000000 | r << 16 | g << 8 | b
            }
        }
        (2, 4) => 0xff000000 | (value & 0xf800) << 8 | (value & 0x07e0) << 5 | (value & 0x1f) << 3,
        (4, 2) => (value >> 8) & 0xf800 | (value >> 5) & 0x07e0 | (value >> 3) & 0x1f,
        _ => value,
    }
}

#[cfg(test)]
#[path = "../../tests/unit/graphics/raster.rs"]
mod tests;
