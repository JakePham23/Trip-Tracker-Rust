//! Pure-Rust IEEE-754 `fdlibm` `sin`, `cos`, and `atan2` matching V8's `Math.sin`/`Math.cos`/`Math.atan2`.
#![allow(clippy::excessive_precision, clippy::approx_constant)]

#[inline]
fn high_word(x: f64) -> i32 {
    (x.to_bits() >> 32) as i32
}

#[inline]
fn low_word(x: f64) -> u32 {
    x.to_bits() as u32
}

#[inline]
fn with_high(x: f64, hi: i32) -> f64 {
    f64::from_bits(((hi as u32 as u64) << 32) | (x.to_bits() & 0xFFFF_FFFF))
}

#[inline]
fn from_words(hi: i32, lo: u32) -> f64 {
    f64::from_bits(((hi as u32 as u64) << 32) | (lo as u64))
}

fn kernel_sin(x: f64, y: f64, iy: i32) -> f64 {
    const HALF: f64 = 5.00000000000000000000e-01;
    const S1: f64 = -1.66666666666666324348e-01;
    const S2: f64 = 8.33333333332248946124e-03;
    const S3: f64 = -1.98412698298579493134e-04;
    const S4: f64 = 2.75573137070700676789e-06;
    const S5: f64 = -2.50507602534068634195e-08;
    const S6: f64 = 1.58969099521155010221e-10;

    let ix = high_word(x) & 0x7FFF_FFFF;
    if ix < 0x3E40_0000 && (x as i32) == 0 {
        return x;
    }
    let z = x * x;
    let v = z * x;
    let r = S2 + z * (S3 + z * (S4 + z * (S5 + z * S6)));
    if iy == 0 {
        x + v * (S1 + z * r)
    } else {
        x - ((z * (HALF * y - v * r) - y) - v * S1)
    }
}

fn kernel_cos(x: f64, y: f64) -> f64 {
    const ONE: f64 = 1.0;
    const C1: f64 = 4.16666666666666019037e-02;
    const C2: f64 = -1.38888888888741095749e-03;
    const C3: f64 = 2.48015872894767294178e-05;
    const C4: f64 = -2.75573143513906633035e-07;
    const C5: f64 = 2.08757232129817482790e-09;
    const C6: f64 = -1.13596475577881948265e-11;

    let ix = high_word(x) & 0x7FFF_FFFF;
    if ix < 0x3E40_0000 && (x as i32) == 0 {
        return ONE;
    }
    let z = x * x;
    let r = z * (C1 + z * (C2 + z * (C3 + z * (C4 + z * (C5 + z * C6)))));
    if ix < 0x3FD3_3333 {
        ONE - (0.5 * z - (z * r - x * y))
    } else {
        let qx = if ix > 0x3FE9_0000 {
            0.28125
        } else {
            from_words(ix - 0x0020_0000, 0)
        };
        let hz = 0.5 * z - qx;
        let a = ONE - qx;
        a - (hz - (z * r - x * y))
    }
}

fn kernel_rem_pio2(x: &[f64], e0: i32, nx: usize, prec: usize) -> (i32, [f64; 3]) {
    const TWO24: f64 = 1.67772160000000000000e+07;
    const TWON24: f64 = 5.96046447753906250000e-08;
    const INIT_JK: [usize; 4] = [2, 3, 4, 6];
    const PI_O_2: [f64; 8] = [
        1.57079625129699707031e+00,
        7.54978941586159635335e-08,
        5.39030252995776476554e-15,
        3.28200341580791294123e-22,
        1.27065575308067607349e-29,
        1.22933308981111328932e-36,
        2.73370053816464559624e-44,
        2.16741683877804819444e-51,
    ];
    const TWO_OVER_PI: [i32; 66] = [
        0xA2F983, 0x6E4E44, 0x1529FC, 0x2757D1, 0xF534DD, 0xC0DB62, 0x95993C, 0x439041, 0xFE5163,
        0xABDEBB, 0xC561B7, 0x246E3A, 0x424DD2, 0xE00649, 0x2EEA09, 0xD1921C, 0xFE1DEB, 0x1CB129,
        0xA73EE8, 0x8235F5, 0x2EBB44, 0x84E99C, 0x7026B4, 0x5F7E41, 0x3991D6, 0x398353, 0x39F49C,
        0x845F8B, 0xBDF928, 0x3B1FF8, 0x97FFDE, 0x05980F, 0xEF2F11, 0x8B5A0A, 0x6D1F6D, 0x367ECF,
        0x27CB09, 0xB74F46, 0x3F669E, 0x5FEA2D, 0x7527BA, 0xC7EBE5, 0xF17B3D, 0x0739F7, 0x8A5292,
        0xEA6BFB, 0x5FB11F, 0x8D5D08, 0x560330, 0x46FC7B, 0x6BABF0, 0xCFBC20, 0x9AF436, 0x1DA9E3,
        0x91615E, 0xE61B08, 0x659985, 0x5F14A0, 0x68408D, 0xFFD880, 0x4D7327, 0x310606, 0x1556CA,
        0x73A8C9, 0x60E27B, 0xC08C6B,
    ];

    let jk = INIT_JK[prec];
    let jp = jk;
    let jx = nx - 1;
    let jv = ((e0 - 3) / 24).max(0) as usize;

    let mut q = [0.0_f64; 20];
    let mut iq = [0_i32; 20];
    let mut f = [0.0_f64; 20];

    let mut j = jv as isize - jx as isize;
    let m = jx + jk;
    for item in f.iter_mut().take(m + 1) {
        *item = if j < 0 {
            0.0
        } else {
            TWO_OVER_PI[j as usize] as f64
        };
        j += 1;
    }

    for i in 0..=jk {
        let mut fw = 0.0;
        for jj in 0..=jx {
            fw += x[jj] * f[jx + i - jj];
        }
        q[i] = fw;
    }

    let mut jz = jk;
    let mut q0 = e0 - 24 * (jv as i32 + 1);

    let mut n: i32;
    let mut ih: i32;
    let mut z: f64;

    loop {
        let mut i = 0_usize;
        let mut j_idx = jz;
        z = q[jz];
        while j_idx > 0 {
            let fw = (TWON24 * z) as i32 as f64;
            iq[i] = (z - TWO24 * fw) as i32;
            z = q[j_idx - 1] + fw;
            i += 1;
            j_idx -= 1;
        }

        z *= (q0 as f64).exp2();
        z -= 8.0 * (z * 0.125).floor();
        n = z as i32;
        z -= n as f64;
        ih = 0;

        if q0 > 0 {
            let i_shift = iq[jz - 1] >> (24 - q0);
            n += i_shift;
            iq[jz - 1] -= i_shift << (24 - q0);
            ih = iq[jz - 1] >> (23 - q0);
        } else if q0 == 0 {
            ih = iq[jz - 1] >> 23;
        } else if z >= 0.5 {
            ih = 2;
        }

        if ih > 0 {
            n += 1;
            let mut carry = 0_i32;
            for item in iq.iter_mut().take(jz) {
                let i1 = *item;
                if carry == 0 {
                    if i1 != 0 {
                        carry = 1;
                        *item = 0x100_0000 - i1;
                    }
                } else {
                    *item = 0xFF_FFFF - i1;
                }
            }
            if q0 > 0 {
                match q0 {
                    1 => iq[jz - 1] &= 0x7F_FFFF,
                    2 => iq[jz - 1] &= 0x3F_FFFF,
                    _ => {}
                }
            }
            if ih == 2 {
                z = 1.0 - z;
                if carry != 0 {
                    z -= (q0 as f64).exp2();
                }
            }
        }

        if z == 0.0 {
            let mut j_zero = 0_i32;
            for &val in iq.iter().take(jz) {
                j_zero |= val;
            }
            if j_zero == 0 {
                let mut k = 1_usize;
                while iq[jz - k] == 0 {
                    k += 1;
                }
                for i_add in (jz + 1)..=(jz + k) {
                    f[jx + i_add] = TWO_OVER_PI[jv + i_add] as f64;
                    let mut fw_add = 0.0;
                    for jj in 0..=jx {
                        fw_add += x[jj] * f[jx + i_add - jj];
                    }
                    q[i_add] = fw_add;
                }
                jz += k;
                q0 -= 24 * (k as i32);
                continue;
            }
        }
        break;
    }

    if z != 0.0 {
        z /= (q0 as f64).exp2();
        if z >= TWO24 {
            let fw = (TWON24 * z).floor();
            iq[jz] = (z - TWO24 * fw) as i32;
            jz += 1;
            q0 += 24;
            iq[jz] = fw as i32;
        } else {
            iq[jz] = z as i32;
        }
    }

    let mut fw = (q0 as f64).exp2();
    for i in (0..=jz).rev() {
        q[i] = fw * (iq[i] as f64);
        fw *= TWON24;
    }

    let mut fq_exact = [0.0_f64; 20];
    for i in (0..=jz).rev() {
        let mut fw_s = 0.0;
        let limit = jp.min(jz - i);
        for k in 0..=limit {
            fw_s += PI_O_2[k] * q[i + k];
        }
        fq_exact[jz - i] = fw_s;
    }

    let mut y = [0.0_f64; 3];
    match prec {
        0 => {
            let mut fw_s = 0.0;
            for i in (0..=jz).rev() {
                fw_s += fq_exact[i];
            }
            y[0] = if ih == 0 { fw_s } else { -fw_s };
        }
        1 | 2 => {
            let mut fw_s = 0.0;
            for i in (0..=jz).rev() {
                fw_s += fq_exact[i];
            }
            y[0] = if ih == 0 { fw_s } else { -fw_s };
            fw_s = fq_exact[0] - fw_s;
            for &item in fq_exact.iter().take(jz + 1).skip(1) {
                fw_s += item;
            }
            y[1] = if ih == 0 { fw_s } else { -fw_s };
        }
        _ => {
            for i in (1..=jz).rev() {
                let fw_s = fq_exact[i - 1] + fq_exact[i];
                fq_exact[i] += fq_exact[i - 1] - fw_s;
                fq_exact[i - 1] = fw_s;
            }
            for i in (2..=jz).rev() {
                let fw_s = fq_exact[i - 1] + fq_exact[i];
                fq_exact[i] += fq_exact[i - 1] - fw_s;
                fq_exact[i - 1] = fw_s;
            }
            let mut fw_s = 0.0;
            for i in (2..=jz).rev() {
                fw_s += fq_exact[i];
            }
            if ih == 0 {
                y[0] = fq_exact[0];
                y[1] = fq_exact[1];
                y[2] = fw_s;
            } else {
                y[0] = -fq_exact[0];
                y[1] = -fq_exact[1];
                y[2] = -fw_s;
            }
        }
    }

    (n & 7, y)
}

fn rem_pio2(x: f64) -> (i32, [f64; 2]) {
    const INVPIO2: f64 = 6.36619772367581382433e-01;
    const PIO2_1: f64 = 1.57079632673412561417e+00;
    const PIO2_1T: f64 = 6.07710050650619224932e-11;
    const PIO2_2: f64 = 6.07710050630396597660e-11;
    const PIO2_2T: f64 = 2.02226624879595063154e-21;
    const PIO2_3: f64 = 2.02226624871116645580e-21;
    const PIO2_3T: f64 = 8.47842766036889956997e-32;
    const TWO24: f64 = 1.67772160000000000000e+07;

    let hx = high_word(x);
    let ix = hx & 0x7FFF_FFFF;

    if ix <= 0x3FE9_21FB {
        return (0, [x, 0.0]);
    }

    if ix < 0x4002_D97C {
        if hx > 0 {
            let z = x - PIO2_1;
            if ix != 0x3FF9_21FB {
                return (1, [z - PIO2_1T, (z - (z - PIO2_1T)) - PIO2_1T]);
            }
            let z2 = z - PIO2_2;
            let y0 = z2 - PIO2_2T;
            let y1 = (z2 - y0) - PIO2_2T;
            return (1, [y0, y1]);
        } else {
            let z = x + PIO2_1;
            if ix != 0x3FF9_21FB {
                return (-1, [z + PIO2_1T, (z - (z + PIO2_1T)) + PIO2_1T]);
            }
            let z2 = z + PIO2_2;
            let y0 = z2 + PIO2_2T;
            let y1 = (z2 - y0) + PIO2_2T;
            return (-1, [y0, y1]);
        }
    }

    if ix <= 0x4139_21FB {
        let t = x.abs();
        let n = (t * INVPIO2 + 0.5).floor() as i32;
        let fn_val = n as f64;
        let mut r = t - fn_val * PIO2_1;
        let mut w = fn_val * PIO2_1T;
        let mut y0 = r - w;
        if (ix >> 20) - ((high_word(y0) & 0x7FFF_FFFF) >> 20) > 16 {
            let t2 = r;
            w = fn_val * PIO2_2;
            r = t2 - w;
            w = fn_val * PIO2_2T - ((t2 - r) - w);
            y0 = r - w;
            if (ix >> 20) - ((high_word(y0) & 0x7FFF_FFFF) >> 20) > 49 {
                let t3 = r;
                w = fn_val * PIO2_3;
                r = t3 - w;
                w = fn_val * PIO2_3T - ((t3 - r) - w);
                y0 = r - w;
            }
        }
        let y1 = (r - y0) - w;
        if hx < 0 {
            return (-n, [-y0, -y1]);
        }
        return (n, [y0, y1]);
    }

    if ix >= 0x7FF0_0000 {
        return (0, [f64::NAN, 0.0]);
    }

    let e0 = (ix >> 20) - 1046;
    let mut z = with_high(x, ix - (e0 << 20));
    let mut tx = [0.0_f64; 3];
    for item in tx.iter_mut().take(2) {
        *item = z as i32 as f64;
        z = (z - *item) * TWO24;
    }
    tx[2] = z;
    let mut nx = 3_usize;
    while tx[nx - 1] == 0.0 {
        nx -= 1;
    }
    let (n, y3) = kernel_rem_pio2(&tx, e0, nx, 2);
    if hx < 0 {
        (-n, [-y3[0], -y3[1]])
    } else {
        (n, [y3[0], y3[1]])
    }
}

pub fn sin(x: f64) -> f64 {
    let ix = high_word(x) & 0x7FFF_FFFF;
    if ix <= 0x3FE9_21FB {
        return kernel_sin(x, 0.0, 0);
    }
    if ix >= 0x7FF0_0000 {
        return f64::NAN;
    }
    let (n, y) = rem_pio2(x);
    match n & 3 {
        0 => kernel_sin(y[0], y[1], 1),
        1 => kernel_cos(y[0], y[1]),
        2 => -kernel_sin(y[0], y[1], 1),
        _ => -kernel_cos(y[0], y[1]),
    }
}

pub fn cos(x: f64) -> f64 {
    let ix = high_word(x) & 0x7FFF_FFFF;
    if ix <= 0x3FE9_21FB {
        return kernel_cos(x, 0.0);
    }
    if ix >= 0x7FF0_0000 {
        return f64::NAN;
    }
    let (n, y) = rem_pio2(x);
    match n & 3 {
        0 => kernel_cos(y[0], y[1]),
        1 => -kernel_sin(y[0], y[1], 1),
        2 => -kernel_cos(y[0], y[1]),
        _ => kernel_sin(y[0], y[1], 1),
    }
}

pub fn atan2(y: f64, x: f64) -> f64 {
    const TINY: f64 = 1.0e-300;
    const ZERO: f64 = 0.0;
    const PI_O_4: f64 = 7.8539816339744827900e-01;
    const PI_O_2: f64 = 1.5707963267948965580e+00;
    const PI: f64 = 3.1415926535897931160e+00;
    const PI_LO: f64 = 1.2246467991473531772e-16;
    const ATANHI: [f64; 4] = [
        4.63647609000806093515e-01,
        7.85398163397448278999e-01,
        9.82793723247329054082e-01,
        1.57079632679489655800e+00,
    ];
    const ATANLO: [f64; 4] = [
        2.26987774529616870924e-17,
        3.06161699786838301793e-17,
        1.39033110312309984516e-17,
        6.12323399573676603587e-17,
    ];
    const A_T: [f64; 11] = [
        3.33333333333329318027e-01,
        -1.99999999998764832476e-01,
        1.42857142725034663711e-01,
        -1.11111104054623557880e-01,
        9.09088713343650656196e-02,
        -7.69187620504482999495e-02,
        6.66107313738753120669e-02,
        -5.83357013379057348645e-02,
        4.97687799461593236017e-02,
        -3.65315727442169155270e-02,
        1.62858201153657823623e-02,
    ];

    fn atan_fdlibm(x: f64) -> f64 {
        let hx = high_word(x);
        let ix = hx & 0x7FFF_FFFF;
        if ix >= 0x4410_0000 {
            if ix > 0x7FF0_0000 || (ix == 0x7FF0_0000 && low_word(x) != 0) {
                return x + x;
            }
            return if hx > 0 {
                ATANHI[3] + ATANLO[3]
            } else {
                -ATANHI[3] - ATANLO[3]
            };
        }
        let (id, ax) = if ix < 0x3FDC_0000 {
            if ix < 0x3E20_0000 && TINY + x > 1.0 {
                return x;
            }
            (-1_isize, x.abs())
        } else {
            let mut ax = x.abs();
            if ix < 0x3FF3_0000 {
                if ix < 0x3FE6_0000 {
                    ax = (2.0 * ax - 1.0) / (2.0 + ax);
                    (0, ax)
                } else {
                    ax = (ax - 1.0) / (ax + 1.0);
                    (1, ax)
                }
            } else if ix < 0x4003_8000 {
                ax = (ax - 1.5) / (1.0 + 1.5 * ax);
                (2, ax)
            } else {
                ax = -1.0 / ax;
                (3, ax)
            }
        };
        let z = ax * ax;
        let w = z * z;
        let s1 =
            z * (A_T[0] + w * (A_T[2] + w * (A_T[4] + w * (A_T[6] + w * (A_T[8] + w * A_T[10])))));
        let s2 = w * (A_T[1] + w * (A_T[3] + w * (A_T[5] + w * (A_T[7] + w * A_T[9]))));
        if id < 0 {
            x - x * (s1 + s2)
        } else {
            let idx = id as usize;
            let z_res = ATANHI[idx] - ((ax * (s1 + s2) - ATANLO[idx]) - ax);
            if hx < 0 { -z_res } else { z_res }
        }
    }

    let hx = high_word(x);
    let ix = hx & 0x7FFF_FFFF;
    let lx = low_word(x);
    let hy = high_word(y);
    let iy = hy & 0x7FFF_FFFF;
    let ly = low_word(y);

    if ((ix | ((lx | lx.wrapping_neg()) >> 31) as i32) > 0x7FF0_0000)
        || ((iy | ((ly | ly.wrapping_neg()) >> 31) as i32) > 0x7FF0_0000)
    {
        return x + y;
    }
    if ((hx - 0x3FF0_0000) | lx as i32) == 0 {
        return atan_fdlibm(y);
    }
    let m = ((hy >> 31) & 1) | ((hx >> 30) & 2);

    if (iy | ly as i32) == 0 {
        return match m {
            0 | 1 => y,
            2 => PI + TINY,
            _ => -PI - TINY,
        };
    }
    if (ix | lx as i32) == 0 {
        return if hy < 0 {
            -PI_O_2 - TINY
        } else {
            PI_O_2 + TINY
        };
    }
    if ix == 0x7FF0_0000 {
        if iy == 0x7FF0_0000 {
            return match m {
                0 => PI_O_4 + TINY,
                1 => -PI_O_4 - TINY,
                2 => 3.0 * PI_O_4 + TINY,
                _ => -3.0 * PI_O_4 - TINY,
            };
        } else {
            return match m {
                0 => ZERO,
                1 => -ZERO,
                2 => PI + TINY,
                _ => -PI - TINY,
            };
        }
    }
    if iy == 0x7FF0_0000 {
        return if hy < 0 {
            -PI_O_2 - TINY
        } else {
            PI_O_2 + TINY
        };
    }

    let k = (iy - ix) >> 20;
    let z = if k > 60 {
        PI_O_2 + 0.5 * PI_LO
    } else if hx < 0 && k < -60 {
        0.0
    } else {
        atan_fdlibm((y / x).abs())
    };
    match m {
        0 => z,
        1 => -z,
        2 => PI - (z - PI_LO),
        _ => (z - PI_LO) - PI,
    }
}
