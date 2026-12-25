use crate::castle::CASTLE_MASK;
use crate::constants::{queen_attacks, FILE_A, FILE_H};
use crate::network::{EvalTable, Network};
use crate::{
    bitboard::BitBoard,
    castle::CastlingRights,
    constants::{
        bishop_attacks, rook_attacks, CASTLES, KING_ATTACKS, KNIGHT_ATTACKS, PIECE_VALUES,
    },
    moves::{Move, MoveKind},
    piece::{Colour, Piece},
    square::Square,
    zobrist::ZHash,
};

use super::constants::{between, pinned_moves, PAWN_ATTACKS};
use super::moves::MoveList;

#[derive(Copy, Clone)]
pub struct Board {
    pub pieces: [BitBoard; 6],
    pub sides: [BitBoard; 2],

    piece_map: [Piece; Square::COUNT],

    pub side: Colour,
    pub castling_rights: CastlingRights,
    pub en_passant: Option<Square>,
    pub halfmoves: u8,
    pub hash: ZHash,
    pub checkers: BitBoard,
    pub threats: BitBoard,
    pub pinned: BitBoard,
}

impl Board {
    pub fn new() -> Self {
        Board {
            pieces: [BitBoard::EMPTY; 6],
            sides: [BitBoard::EMPTY; 2],
            piece_map: [Piece::Empty; Square::COUNT],
            en_passant: None,
            castling_rights: CastlingRights::NONE,
            halfmoves: 0,
            side: Colour::White,
            hash: ZHash::NULL,
            checkers: BitBoard::EMPTY,
            threats: BitBoard::EMPTY,
            pinned: BitBoard::EMPTY,
        }
    }

    pub fn default() -> Self {
        Self::from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1")
    }

    pub fn piece_at(&self, square: Square) -> Piece {
        self.piece_map[square.index()]
    }

    pub fn capture_piece(&self, m: Move) -> Piece {
        if m.get_type() == MoveKind::EnPassant {
            match self.side {
                Colour::Black => Piece::WP,
                Colour::White => Piece::BP,
            }
        } else {
            self.piece_at(m.get_dest())
        }
    }

    pub fn occupied(&self) -> BitBoard {
        self.sides[0] | self.sides[1]
    }

    fn diagonals(&self) -> BitBoard {
        self.pieces[Piece::WB.index()] | self.pieces[Piece::WQ.index()]
    }

    fn orthogonals(&self) -> BitBoard {
        self.pieces[Piece::WR.index()] | self.pieces[Piece::WQ.index()]
    }

    fn toggle_piece(&mut self, piece: Piece, square: Square) {
        self.sides[piece.colour() as usize] ^= square.to_board();
        self.pieces[piece.index()] ^= square.to_board();
        self.hash.hash_piece(piece, square);
    }

    fn set_piece(&mut self, piece: Piece, square: Square) {
        self.toggle_piece(piece, square);
        self.piece_map[square.index()] = piece;
    }

    fn remove_piece(&mut self, square: Square) {
        self.toggle_piece(self.piece_at(square), square);
        self.piece_map[square.index()] = Piece::Empty;
    }

    pub fn make_move(&mut self, m: Move) {
        let (src, dest) = (m.get_source(), m.get_dest());
        let src_piece = self.piece_at(src);
        let move_type = m.get_type();
        let old_rights = self.castling_rights;

        if let Some(square) = self.en_passant {
            self.en_passant = None;
            self.hash.hash_enpassant(square);
        }

        if src_piece.is_pawn() || matches!(move_type, MoveKind::Capture) {
            self.halfmoves = 0
        } else {
            self.halfmoves += 1;
        }

        let new_rights =
            CastlingRights(old_rights.0 & CASTLE_MASK[src.index()] & CASTLE_MASK[dest.index()]);
        if new_rights != old_rights {
            self.castling_rights = new_rights;
            self.hash.swap_castle(old_rights, new_rights);
        }

        match move_type {
            MoveKind::Quiet | MoveKind::DoublePush => {
                self.remove_piece(src);
                self.set_piece(src_piece, dest);

                if matches!(move_type, MoveKind::DoublePush) {
                    self.en_passant = Some(src.shift::<8>(src_piece.colour()));
                    self.hash.hash_enpassant(self.en_passant.unwrap());
                }
            }
            MoveKind::Capture => {
                self.remove_piece(dest);
                self.remove_piece(src);
                self.set_piece(src_piece, dest);
            }
            MoveKind::EnPassant => {
                let captured_pawn_square = dest.shift::<8>(!src_piece.colour());
                self.remove_piece(captured_pawn_square);
                self.remove_piece(src);
                self.set_piece(src_piece, dest);
            }
            MoveKind::Castle => {
                let is_kingside = dest.col() > src.col();
                let (rook_src_col, rook_dest_col) = if is_kingside { (7, 5) } else { (0, 3) };
                let row = src.row();
                let rook_src = Square::from_row_col(row, rook_src_col);
                let rook_dest = Square::from_row_col(row, rook_dest_col);
                let rook_piece = self.piece_at(rook_src);

                self.remove_piece(src);
                self.remove_piece(rook_src);
                self.set_piece(src_piece, dest);
                self.set_piece(rook_piece, rook_dest);
            }
            _ => {
                #[cfg(debug_assertions)]
                assert!(move_type.is_promotion(), "Expected a promotion move");
                let promo_piece = move_type.get_promotion(src_piece.colour());
                self.remove_piece(src);
                if move_type.is_capture() {
                    self.remove_piece(dest);
                }
                self.set_piece(promo_piece, dest);
            }
        }

        self.side = !self.side;
        self.hash.hash_side();
        self.calculate_threats();
        self.pinned_and_checkers();
    }

    /// Updates the threats bitboard with the current squares under attack by any piece of the
    /// opposite board colour
    fn calculate_threats(&mut self) {
        let attacker = !self.side as usize;
        let occ = self.occupied() ^ self.king_square(self.side as usize).to_board();
        let pieces = self.pieces.map(|bb| bb & self.sides[attacker]);

        // Pawn attacks
        let pawns = pieces[Piece::WP.index()].0;
        self.threats.0 = if attacker == 0 {
            (pawns & !FILE_A) << 7 | (pawns & !FILE_H) << 9
        } else {
            (pawns & !FILE_H) >> 7 | (pawns & !FILE_A) >> 9
        };

        for sq in self.orthogonals() & self.sides[attacker] {
            self.threats |= rook_attacks(occ.0, sq.index());
        }

        for sq in self.diagonals() & self.sides[attacker] {
            self.threats |= bishop_attacks(occ.0, sq.index());
        }

        for sq in pieces[Piece::WN.index()] {
            self.threats |= KNIGHT_ATTACKS[sq.index()];
        }

        self.threats |= KING_ATTACKS[self.king_square(attacker).index()];
    }

    /// Updates the pinned and checkers bitboards to include all of current board
    /// side pieces which are pinned and all enemy pieces which are currently providing
    /// a check
    fn pinned_and_checkers(&mut self) {
        self.pinned = BitBoard::EMPTY;
        let opps = self.sides[!self.side as usize];
        let king_sq = self.king_square(self.side as usize);
        let king = king_sq.index();

        self.checkers = opps
            & (KNIGHT_ATTACKS[king] & self.pieces[Piece::WN.index()]
                | PAWN_ATTACKS[self.side as usize][king] & self.pieces[Piece::WP.index()]);

        let sliders = opps
            & (bishop_attacks(0, king) & self.diagonals()
                | rook_attacks(0, king) & self.orthogonals());

        for sq in sliders {
            let blockers = between(sq, king_sq) & self.occupied();
            match blockers.count_bits() {
                0 => self.checkers |= sq.to_board(),
                1 => self.pinned |= blockers & self.sides[self.side as usize],
                _ => {}
            }
        }
    }

    pub fn generate_pseudo_moves<const QUIET: bool>(&self) -> MoveList {
        let mut moves = MoveList::default();
        let occ = self.occupied();
        let king = self.king_square(self.side as usize);
        let us = self.sides[self.side as usize];

        self.push_moves::<QUIET>(king, KING_ATTACKS[king.index()], &mut moves);
        if QUIET && !self.in_check() {
            for (dest, path, safe, right) in CASTLES[self.side as usize] {
                if self.castling_rights.0 & right != 0
                    && path & occ | safe & self.threats == BitBoard::EMPTY
                {
                    moves.push(Move::new(king, dest, MoveKind::Castle));
                }
            }
        }

        // If there is more than 1 checker, the only possible move comes from the king
        if self.checkers.count_bits() > 1 {
            return moves;
        }

        self.push_pawn_moves::<QUIET>(&mut moves);

        let [_, knights, bishops, rooks, queens, _] = self.pieces.map(|bb| bb & us);
        for sq in knights {
            self.push_moves::<QUIET>(sq, KNIGHT_ATTACKS[sq.index()], &mut moves);
        }
        for sq in bishops {
            self.push_moves::<QUIET>(sq, bishop_attacks(occ.0, sq.index()), &mut moves);
        }
        for sq in rooks {
            self.push_moves::<QUIET>(sq, rook_attacks(occ.0, sq.index()), &mut moves);
        }
        for sq in queens {
            self.push_moves::<QUIET>(sq, queen_attacks(occ.0, sq.index()), &mut moves);
        }

        moves
    }

    /// Returns wether the given move is legal or not by checking if the king would end in check after
    /// the move
    pub fn is_legal(&self, m: Move) -> bool {
        let src = m.get_source();
        let dest = m.get_dest();
        let king = self.king_square(self.side as usize);

        if m.get_type() == MoveKind::EnPassant {
            let captured = dest.shift::<8>(!self.side);
            let occ = self.occupied() ^ src.to_board() ^ dest.to_board() ^ captured.to_board();
            let sliders = bishop_attacks(occ.0, king.index()) & self.diagonals()
                | rook_attacks(occ.0, king.index()) & self.orthogonals();
            return sliders & self.sides[!self.side as usize] == BitBoard::EMPTY;
        }

        if src == king {
            return !self.threats.contains(dest);
        }

        if self.pinned.contains(src) && !pinned_moves(king, src).contains(dest) {
            return false;
        }

        match self.checkers.count_bits() {
            0 => true,
            1 => (between(king, self.checkers.lsb()) | self.checkers).contains(dest),
            _ => false,
        }
    }

    pub fn history_index(&self, sq: Square) -> usize {
        sq.index() + Square::COUNT * self.threats.contains(sq) as usize
    }

    pub fn in_check(&self) -> bool {
        self.checkers != BitBoard::EMPTY
    }

    pub fn make_null_move(&mut self) {
        self.side = !self.side;
        self.hash.hash_side();

        if let Some(sq) = self.en_passant {
            self.hash.hash_enpassant(sq);
            self.en_passant = None;
        }

        self.calculate_threats();
        self.pinned_and_checkers();
    }

    pub fn is_king_pawn(&self) -> bool {
        let occ = self.sides[self.side as usize];
        let pawn_king = self.pieces[Piece::WP.index()] | self.pieces[Piece::WK.index()];
        occ ^ (occ & pawn_king) == BitBoard::EMPTY
    }

    pub fn is_draw(&self) -> bool {
        if self.halfmoves >= 100 {
            return true;
        }

        if self.pieces[Piece::WP.index()]
            | self.pieces[Piece::WQ.index()]
            | self.pieces[Piece::WR.index()]
            == BitBoard::EMPTY
        {
            if (self.sides[Colour::White as usize] | self.sides[Colour::Black as usize])
                .count_bits()
                <= 3
            {
                return true;
            }

            if self.pieces[Piece::WN.index()] != BitBoard::EMPTY {
                return false;
            }

            let bishop_pos = self.pieces[Piece::WB.index()];
            return bishop_pos & BitBoard::WHITE_SQUARES == bishop_pos
                || bishop_pos & BitBoard::BLACK_SQUARES == bishop_pos;
        }

        false
    }

    fn king_square(&self, colour: usize) -> Square {
        let king_bb = self.pieces[Piece::WK.index()] & self.sides[colour];
        king_bb.lsb()
    }

    pub fn evaluate(&self, cache: &mut EvalTable) -> i32 {
        let key = self.hash.0;
        let slot = &mut cache.scores[usize::from(key as u16)];
        if slot.0 == key && key != 0 {
            return slot.1;
        }

        let white_king_sq = self.king_square(Colour::White as usize).index();
        let black_king_sq = self.king_square(Colour::Black as usize).index();

        let wbucket = Network::get_bucket::<0>(white_king_sq);
        let bbucket = Network::get_bucket::<1>(black_king_sq);

        let entry = &mut cache.table[wbucket][bbucket];

        let mut addf = [[0u16; 32]; 2];
        let mut subf = [[0u16; 32]; 2];
        let (adds, subs) = self.fill_diff(
            &entry.bbs,
            &mut addf,
            &mut subf,
            white_king_sq,
            black_king_sq,
        );

        entry.white.update_multi(&addf[0][..adds], &subf[0][..subs]);
        entry.black.update_multi(&addf[1][..adds], &subf[1][..subs]);

        let [white, black] = self.sides;
        let [p, n, b, r, q, k] = self.pieces;
        entry.bbs = [white, black, p, n, b, r, q, k].map(|bb| bb.0);

        let eval = match self.side {
            Colour::White => Network::out(&entry.white, &entry.black),
            Colour::Black => Network::out(&entry.black, &entry.white),
        };

        let score = self.scale(eval);
        *slot = (key, score);
        score
    }

    fn fill_diff(
        &self,
        bbs: &[u64; 8],
        add_feats: &mut [[u16; 32]; 2],
        sub_feats: &mut [[u16; 32]; 2],
        white_king_sq: usize,
        black_king_sq: usize,
    ) -> (usize, usize) {
        let mut adds = 0;
        let mut subs = 0;

        let wflip = if white_king_sq % 8 > 3 { 7 } else { 0 };
        let bflip = if black_king_sq % 8 > 3 { 7 } else { 0 } ^ 56;

        for side in [Colour::White as usize, Colour::Black as usize] {
            let old_boys = bbs[side];
            let new_boys = self.sides[side].0;

            for (piece, &old_bb) in bbs[2..8].iter().enumerate() {
                let old_bb = old_bb & old_boys;
                let new_bb = self.pieces[piece].0 & new_boys;

                let wbase = Network::get_base_index::<0>(side, piece, white_king_sq) as u16;
                let bbase = Network::get_base_index::<1>(side, piece, black_king_sq) as u16;

                for sq in BitBoard(new_bb & !old_bb) {
                    let sq_idx = sq.index() as u16;
                    add_feats[0][adds] = wbase + (sq_idx ^ wflip);
                    add_feats[1][adds] = bbase + (sq_idx ^ bflip);
                    adds += 1;
                }

                for sq in BitBoard(old_bb & !new_bb) {
                    let sq_idx = sq.index() as u16;
                    sub_feats[0][subs] = wbase + (sq_idx ^ wflip);
                    sub_feats[1][subs] = bbase + (sq_idx ^ bflip);
                    subs += 1;
                }
            }
        }

        (adds, subs)
    }

    fn scale(&self, eval: i32) -> i32 {
        let material: i32 = self.pieces[1..]
            .iter()
            .zip(&PIECE_VALUES[1..])
            .map(|(bb, value)| bb.count_bits() as i32 * value)
            .sum();

        eval * (700 + material / 32) / 1024
    }

    /// Static exchange evaluation method, it does not check wether
    /// or not the move is a capture as it is only used in move_score
    /// for capture moves
    pub fn see(&self, m: Move, threshold: i32) -> bool {
        let (src, dest, kind) = (m.get_source(), m.get_dest(), m.get_type());
        let mut victim = PIECE_VALUES[self.piece_at(src).index()];
        let mut score = -threshold;
        if kind.is_capture() {
            score += PIECE_VALUES[self.capture_piece(m).index()];
        }
        if kind.is_promotion() {
            victim = PIECE_VALUES[kind.get_promotion(self.side).index()];
            score += victim - PIECE_VALUES[Piece::WP.index()];
        }
        if score < 0 {
            return false;
        }

        score -= victim;
        if score >= 0 {
            return true;
        }

        let mut occ = self.occupied() ^ src.to_board();
        if kind == MoveKind::EnPassant {
            occ ^= dest.shift::<8>(!self.side).to_board();
        }

        let idx = dest.index();
        let [pawns, knights, _, _, _, kings] = self.pieces;
        let mut attackers = occ
            & (KNIGHT_ATTACKS[idx] & knights
                | KING_ATTACKS[idx] & kings
                | PAWN_ATTACKS[0][idx] & pawns & self.sides[1]
                | PAWN_ATTACKS[1][idx] & pawns & self.sides[0]
                | rook_attacks(occ.0, idx) & self.orthogonals()
                | bishop_attacks(occ.0, idx) & self.diagonals());
        let mut stm = !self.side;

        loop {
            let own = attackers & self.sides[stm as usize];
            let Some(piece) = (0..6).find(|&pc| own & self.pieces[pc] != BitBoard::EMPTY) else {
                break;
            };
            occ ^= (own & self.pieces[piece]).lsb().to_board();

            // Reveal the sliders behind the piece that has just captured
            if matches!(piece, 0 | 2 | 4) {
                attackers |= bishop_attacks(occ.0, idx) & self.diagonals();
            }
            if matches!(piece, 3 | 4) {
                attackers |= rook_attacks(occ.0, idx) & self.orthogonals();
            }

            attackers &= occ;
            stm = !stm;

            score = -score - 1 - PIECE_VALUES[piece];
            if score >= 0 {
                // The king cannot capture a defended piece
                if piece == Piece::WK.index()
                    && attackers & self.sides[stm as usize] != BitBoard::EMPTY
                {
                    stm = !stm;
                }
                break;
            }
        }

        self.side != stm
    }

    pub fn from_fen(state: &str) -> Self {
        let fen: Vec<&str> = state.split_whitespace().take(6).collect();

        if fen.len() != 6 {
            panic!("Invalid input FEN string");
        }

        let board_layout = fen[0];
        let mut board = Self::new();
        let (mut row, mut col): (u8, u8) = (7, 0);
        let mut tokens = 0;

        for token in board_layout.chars() {
            match token {
                '/' => {
                    if tokens != 8 {
                        panic!("Invalid number of positions in FEN");
                    }

                    row -= 1;
                    col = 0;
                    tokens = 0;
                }
                '1'..='8' => {
                    let empty_pos = token.to_digit(10).expect("Not a number") as u8;
                    col += empty_pos;
                    tokens += empty_pos;
                }
                _ => {
                    board.set_piece(
                        Piece::from_fen(token),
                        Square::from_row_col(row as usize, col as usize),
                    );

                    col += 1;
                    tokens += 1;
                }
            }
        }

        board.side = match fen[1] {
            "w" => Colour::White,
            "b" => Colour::Black,
            _ => unreachable!(),
        };

        board.castling_rights = CastlingRights::from(fen[2]);

        board.en_passant = match fen[3] {
            "-" => None,
            _ => Some(Square::from(fen[3])),
        };

        board.halfmoves = fen[4].parse::<u8>().unwrap();
        board.hash = ZHash::new(&board);
        board.calculate_threats();
        board.pinned_and_checkers();

        board
    }
}
