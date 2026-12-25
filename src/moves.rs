use crate::{
    search::{CAP_SCORE, KILL_SCORE, PROM_SCORE, TT_SCORE},
    square::Square,
    tables::SearchData,
};

use super::{
    bitboard::BitBoard,
    board::Board,
    constants::PAWN_ATTACKS,
    piece::{Colour, Piece},
};

/// A move needs 16 bits to be stored, the information is contained
/// in the following way:
///
/// ```text
/// 15   14│13  12│11              6 │5                0
/// ┌──────┼──────┼──────────────────┼──────────────────┐
/// │ type │ prom │      dest        │      origin      │
/// └──────┴──────┴──────────────────┴──────────────────┘
///    │      │    └─┬──────────────┘ └─┬──────────────┘
///    │      │      │                  └─ Origin Square (64 positions).
///    │      │      └─ Destination Square (64 positions).
///    │      └─ Promotion piece (Knight|Rook|Queen|Bishop).
///    └─ Move type. Indicates whether it is a promotion, en passant,
///       capture or castling move.
///```
#[derive(PartialEq, Eq, PartialOrd, Clone, Copy, Debug, Default, Hash, Ord)]
pub struct Move(pub u16);

const SRC: u16 = 0b0000_0000_0011_1111;
const DST: u16 = 0b0000_1111_1100_0000;

impl Move {
    pub const NULL: Self = Self(0);

    pub fn new(src: Square, dest: Square, kind: MoveKind) -> Self {
        Self((src.index() as u16) | ((dest.index() as u16) << 6) | ((kind as u16) << 12))
    }

    pub const fn get_source(self) -> Square {
        Square::new((self.0 & SRC) as u8)
    }

    pub const fn get_dest(self) -> Square {
        Square::new(((self.0 & DST) >> 6) as u8)
    }

    pub const fn get_type(self) -> MoveKind {
        // Safety: the upper 4 bits always come from a MoveKind
        unsafe { std::mem::transmute((self.0 >> 12) as u8) }
    }
}

impl std::fmt::Display for Move {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = format!("{}{}", self.get_source(), self.get_dest());
        let move_type = self.get_type();

        if move_type.is_promotion() {
            write!(
                f,
                "{}{}",
                s,
                move_type.get_promotion(Colour::Black).to_char()
            )
        } else {
            write!(f, "{s}")
        }
    }
}

/// MoveKind is a 4-bit enum that represents the type of move
/// Structured as follows:
///
/// 4rd bit: 1 if the move is a promotion, 0 otherwise
#[repr(u8)]
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Debug, Hash)]
pub enum MoveKind {
    Quiet = 0b0000,
    Castle = 0b0001,
    DoublePush = 0b0010,

    // Promotions have 3rd bit set
    KnightPromotion = 0b0100,
    BishopPromotion = 0b0101,
    RookPromotion = 0b0110,
    QueenPromotion = 0b0111,

    // Captures have 4th bit set
    Capture = 0b1000,
    EnPassant = 0b1001,

    KnightCapPromo = 0b1100,
    BishopCapPromo = 0b1101,
    RookCapPromo = 0b1110,
    QueenCapPromo = 0b1111,
}

impl MoveKind {
    const PROMOTIONS: [Self; 4] = [
        Self::QueenPromotion,
        Self::RookPromotion,
        Self::BishopPromotion,
        Self::KnightPromotion,
    ];
    const CAPTURE_PROMOTIONS: [Self; 4] = [
        Self::QueenCapPromo,
        Self::RookCapPromo,
        Self::BishopCapPromo,
        Self::KnightCapPromo,
    ];

    pub const fn is_promotion(self) -> bool {
        self as usize & 0b0100 != 0
    }

    pub const fn is_capture(self) -> bool {
        self as usize & 0b1000 != 0
    }

    pub const fn get_promotion(self, side: Colour) -> Piece {
        const PROMO_MASK: usize = 0b0011;
        const PROMO_PIECES: [[Piece; 4]; 2] = [
            [Piece::WN, Piece::WB, Piece::WR, Piece::WQ],
            [Piece::BN, Piece::BB, Piece::BR, Piece::BQ],
        ];

        PROMO_PIECES[side as usize][self as usize & PROMO_MASK]
    }
}

/// Move Generation Logic
impl Board {
    pub fn push_moves<const QUIET: bool>(
        &self,
        src: Square,
        attacks: BitBoard,
        moves: &mut MoveList,
    ) {
        if QUIET {
            for dest in attacks & !self.occupied() {
                moves.push(Move::new(src, dest, MoveKind::Quiet));
            }
        }

        for dest in attacks & self.sides[!self.side as usize] {
            moves.push(Move::new(src, dest, MoveKind::Capture));
        }
    }

    pub fn push_pawn_moves<const QUIET: bool>(&self, moves: &mut MoveList) {
        let colour = self.side;
        let promo_rank = BitBoard::START_RANKS[!colour as usize];
        let pawns = self.pieces[Piece::WP.index()] & self.sides[colour as usize];
        let opps = self.sides[!colour as usize];
        let empty = !self.occupied();
        let single = empty.shift(colour);
        let pushes = single & pawns;

        if QUIET {
            let double = (single & empty).shift(colour) & BitBoard::START_RANKS[colour as usize];
            for src in double & pawns {
                moves.push(Move::new(
                    src,
                    src.shift::<16>(colour),
                    MoveKind::DoublePush,
                ));
            }

            for src in pushes & !promo_rank {
                moves.push(Move::new(src, src.shift::<8>(colour), MoveKind::Quiet));
            }
        }

        for src in pushes & promo_rank {
            for kind in MoveKind::PROMOTIONS {
                moves.push(Move::new(src, src.shift::<8>(colour), kind));
            }
        }

        for src in pawns & !promo_rank {
            for dest in PAWN_ATTACKS[colour as usize][src.index()] & opps {
                moves.push(Move::new(src, dest, MoveKind::Capture));
            }
        }

        for src in pawns & promo_rank {
            for dest in PAWN_ATTACKS[colour as usize][src.index()] & opps {
                for kind in MoveKind::CAPTURE_PROMOTIONS {
                    moves.push(Move::new(src, dest, kind));
                }
            }
        }

        if let Some(dest) = self.en_passant {
            for src in PAWN_ATTACKS[!colour as usize][dest.index()] & pawns {
                moves.push(Move::new(src, dest, MoveKind::EnPassant));
            }
        }
    }
}

#[derive(Clone, Copy)]
pub struct MoveList {
    pub moves: [Move; MoveList::SIZE],
    len: usize,
}

impl Default for MoveList {
    fn default() -> Self {
        Self {
            moves: [Move::NULL; Self::SIZE],
            len: 0,
        }
    }
}

impl MoveList {
    // Pointer width 64
    pub const SIZE: usize = 252;

    pub fn as_slice(&self) -> &[Move] {
        &self.moves[..self.len]
    }

    pub fn push(&mut self, m: Move) {
        self.moves[self.len] = m;
        self.len += 1;
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn update_pv_line(&mut self, m: Move, old: &MoveList) {
        self.len = old.len + 1;
        self.moves[0] = m;
        self.moves[1..=old.len].copy_from_slice(&old.moves[..old.len]);
    }
}

pub struct MovePicker {
    pub moves: MoveList,
    pub scores: [i32; MoveList::SIZE],
}

impl MovePicker {
    pub fn new<const QUIET: bool>(board: &Board) -> Self {
        Self {
            moves: board.generate_pseudo_moves::<QUIET>(),
            scores: [0; MoveList::SIZE],
        }
    }

    pub fn score_caps(&mut self, board: &Board, data: &SearchData) {
        for (i, m) in self.moves.as_slice().iter().enumerate() {
            self.scores[i] = CAP_SCORE * board.see(*m, 0) as i32;
            if m.get_type().is_capture() {
                self.scores[i] += data.cap_history.get(board, *m);
            }
        }
    }

    pub fn score_moves(&mut self, board: &Board, tt_move: Option<Move>, data: &SearchData) {
        for (i, m) in self.moves.as_slice().iter().enumerate() {
            if Some(*m) == tt_move {
                self.scores[i] = TT_SCORE;
                continue;
            }

            let kind = m.get_type();

            if kind == MoveKind::QueenPromotion {
                self.scores[i] = PROM_SCORE;
                continue;
            }

            if kind.is_capture() {
                self.scores[i] =
                    CAP_SCORE * board.see(*m, 0) as i32 + data.cap_history.get(board, *m);
                continue;
            }

            if *m == data.ply_data[data.ply].killer {
                self.scores[i] = KILL_SCORE;
                continue;
            }

            self.scores[i] = data.history.get(board, *m);
        }
    }

    pub fn next(&mut self) -> Option<(Move, i32)> {
        let scores = &self.scores[..self.moves.len];
        let (best_idx, &best_score) = scores
            .iter()
            .enumerate()
            .rev()
            .max_by_key(|&(_, score)| score)?;

        self.moves.len -= 1;
        self.moves.moves.swap(best_idx, self.moves.len);
        self.scores.swap(best_idx, self.moves.len);

        Some((self.moves.moves[self.moves.len], best_score))
    }
}

impl std::fmt::Display for MoveList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut moves = String::new();

        for m in &self.moves[0..self.len] {
            moves.push_str(&format!(" {m}"));
        }

        write!(f, "{moves}")
    }
}
