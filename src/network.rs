use std::arch::x86_64::*;

// Square: 0-63
// Piece: Pawn = 0, Knight = 1, Bishop = 2, Rook = 3, Queen = 4, King = 5
// Side: White = 0, Black = 1
// Network (768x8 -> 1536)x2 -> 1
const INPUT_SIZE: usize = 768;
const HL_SIZE: usize = 1536;

// Quantization factors
const QA: i32 = 255;
const QB: i32 = 64;
const QAB: i32 = QA * QB;

// Scaling factor
const SCALE: i32 = 400;
const NUM_BUCKETS: usize = 8;
const LANES: usize = if cfg!(target_feature = "avx512bw") {
    32
} else {
    16
};

#[rustfmt::skip]
static BUCKETS: [usize; 64] = [
    0, 1, 2, 3, 11, 10, 9, 8,
    4, 4, 5, 5, 13, 13, 12, 12,
    6, 6, 6, 6, 14, 14, 14, 14,
    6, 6, 6, 6, 14, 14, 14, 14,
    7, 7, 7, 7, 15, 15, 15, 15,
    7, 7, 7, 7, 15, 15, 15, 15,
    7, 7, 7, 7, 15, 15, 15, 15,
    7, 7, 7, 7, 15, 15, 15, 15,
];

static NNUE: Network = unsafe { std::mem::transmute(*include_bytes!("../resources/oxide-v5.bin")) };

#[repr(C)]
pub struct Network {
    pub feature_weights: [Accumulator; INPUT_SIZE * NUM_BUCKETS],
    pub feature_bias: Accumulator,
    output_weights: [Accumulator; 2],
    output_bias: i16,
}

impl Network {
    pub fn out(boys: &Accumulator, opps: &Accumulator) -> i32 {
        let weights = &NNUE.output_weights;
        unsafe {
            let sum = flatten(boys, &weights[0]) + flatten(opps, &weights[1]);
            (sum / QA + i32::from(NNUE.output_bias)) * SCALE / QAB
        }
    }

    #[inline]
    #[rustfmt::skip]
    pub const fn get_bucket<const SIDE: usize>(king_sq: usize) -> usize {
        BUCKETS[if SIDE == 1 { king_sq ^ 0b111000 } else { king_sq }]
    }

    pub const fn get_base_index<const SIDE: usize>(
        side: usize,
        pc: usize,
        mut king_sq: usize,
    ) -> usize {
        if king_sq % 8 > 3 {
            king_sq ^= 7;
        }

        if SIDE == 0 {
            INPUT_SIZE * Self::get_bucket::<0>(king_sq) + [0, 384][side] + 64 * pc
        } else {
            INPUT_SIZE * Self::get_bucket::<1>(king_sq) + [384, 0][side] + 64 * pc
        }
    }
}

#[derive(Clone, Copy)]
#[repr(C, align(64))]
pub struct Accumulator {
    vals: [i16; HL_SIZE],
}

impl Accumulator {
    /// Accumulates in blocks that fit in 8 vector registers, so each block is loaded and stored once
    pub fn update_multi(&mut self, adds: &[u16], subs: &[u16]) {
        const BLOCK: usize = 8 * LANES;

        for (i, vals) in self.vals.as_chunks_mut::<BLOCK>().0.iter_mut().enumerate() {
            let weights = |feat: u16| {
                &NNUE.feature_weights[feat as usize]
                    .vals
                    .as_chunks::<BLOCK>()
                    .0[i]
            };
            let mut acc = *vals;
            for &add in adds {
                let w = weights(add);
                for j in 0..BLOCK {
                    acc[j] = acc[j].wrapping_add(w[j]);
                }
            }
            for &sub in subs {
                let w = weights(sub);
                for j in 0..BLOCK {
                    acc[j] = acc[j].wrapping_sub(w[j]);
                }
            }
            *vals = acc;
        }
    }
}

impl Default for Accumulator {
    fn default() -> Self {
        NNUE.feature_bias
    }
}

#[derive(Clone, Copy, Default)]
pub struct EvalEntry {
    pub bbs: [u64; 8], // Bitboards for pieces and sides
    pub white: Accumulator,
    pub black: Accumulator,
}

pub struct EvalTable {
    pub scores: Vec<(u64, i32)>,
    pub table: Box<[[EvalEntry; 2 * NUM_BUCKETS]; 2 * NUM_BUCKETS]>,
}

impl Default for EvalTable {
    fn default() -> Self {
        let entry = EvalEntry::default();
        Self {
            scores: vec![(0, 0); 1 << 16],
            table: Box::new([[entry; 2 * NUM_BUCKETS]; 2 * NUM_BUCKETS]),
        }
    }
}

#[cfg(not(target_feature = "avx512vnni"))]
#[inline]
unsafe fn flatten(acc: &Accumulator, weights: &Accumulator) -> i32 {
    const CHUNK: usize = 16;
    const NUM_ITERS: usize = HL_SIZE / CHUNK;

    let mut sum = _mm256_setzero_si256();
    let min = _mm256_setzero_si256();
    let max = _mm256_set1_epi16(QA as i16);

    for i in 0..NUM_ITERS {
        let mut v = load_i16s(acc, i * CHUNK);
        v = _mm256_min_epi16(_mm256_max_epi16(v, min), max);
        let w = load_i16s(weights, i * CHUNK);
        let product = _mm256_madd_epi16(v, _mm256_mullo_epi16(v, w));
        sum = _mm256_add_epi32(sum, product);
    }

    horizontal_sum_i32(sum)
}

#[cfg(not(target_feature = "avx512vnni"))]
#[inline]
unsafe fn load_i16s(acc: &Accumulator, start_idx: usize) -> __m256i {
    _mm256_load_si256(acc.vals.as_ptr().add(start_idx).cast())
}

#[cfg(not(target_feature = "avx512vnni"))]
#[inline]
unsafe fn horizontal_sum_i32(sum: __m256i) -> i32 {
    let upper_128 = _mm256_extracti128_si256::<1>(sum);
    let lower_128 = _mm256_castsi256_si128(sum);
    let sum_128 = _mm_add_epi32(upper_128, lower_128);
    let upper_64 = _mm_unpackhi_epi64(sum_128, sum_128);
    let sum_64 = _mm_add_epi32(upper_64, sum_128);
    let upper_32 = _mm_shuffle_epi32::<0b00_00_00_01>(sum_64);
    let sum_32 = _mm_add_epi32(upper_32, sum_64);

    _mm_cvtsi128_si32(sum_32)
}

#[cfg(target_feature = "avx512vnni")]
#[inline]
unsafe fn flatten(acc: &Accumulator, weights: &Accumulator) -> i32 {
    const CHUNK: usize = 32;
    const UNROLL: usize = 4;
    const NUM_ITERS: usize = HL_SIZE / (CHUNK * UNROLL);

    let mut sums = [_mm512_setzero_si512(); UNROLL];
    let min = _mm512_setzero_si512();
    let max = _mm512_set1_epi16(QA as i16);

    for i in 0..NUM_ITERS {
        for (j, sum) in sums.iter_mut().enumerate() {
            let offset = (i * UNROLL + j) * CHUNK;
            let v = _mm512_load_si512(acc.vals.as_ptr().add(offset).cast());
            let v = _mm512_min_epi16(_mm512_max_epi16(v, min), max);
            let w = _mm512_load_si512(weights.vals.as_ptr().add(offset).cast());
            *sum = _mm512_dpwssd_epi32(*sum, v, _mm512_mullo_epi16(v, w));
        }
    }

    sums.into_iter()
        .map(|sum| _mm512_reduce_add_epi32(sum))
        .sum()
}
