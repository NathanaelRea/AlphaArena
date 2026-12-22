//! Chess rules on bitboards: positions, legal moves, attacks, draw material, keys, FEN and SAN.
//!
//! Squares are numbered a1 = 0, b1 = 1, ..., h8 = 63. Colours are `WHITE` (0) and `BLACK` (1); piece
//! types run pawn = 0 to king = 5, the order of the schema's `piece` name list.

pub type Bb = u64;

pub const WHITE: usize = 0;
pub const BLACK: usize = 1;
pub const PAWN: usize = 0;
pub const KNIGHT: usize = 1;
pub const BISHOP: usize = 2;
pub const ROOK: usize = 3;
pub const QUEEN: usize = 4;
pub const KING: usize = 5;
pub const NO_SQUARE: u8 = 64;
/// Castling rights, as bits of `Board::castling`.
pub const WHITE_KINGSIDE: u8 = 1;
pub const WHITE_QUEENSIDE: u8 = 2;
pub const BLACK_KINGSIDE: u8 = 4;
pub const BLACK_QUEENSIDE: u8 = 8;

const LETTERS: [char; 6] = ['p', 'n', 'b', 'r', 'q', 'k'];
const DARK_SQUARES: Bb = 0xAA55_AA55_AA55_AA55;

/// The squares a piece that steps by `deltas` (file, rank) reaches from each square.
const fn leaper(deltas: &[(i32, i32)]) -> [Bb; 64] {
    let mut table = [0; 64];
    let mut sq = 0;
    while sq < 64 {
        let mut i = 0;
        while i < deltas.len() {
            let (file, rank) = (sq as i32 % 8 + deltas[i].0, sq as i32 / 8 + deltas[i].1);
            if file >= 0 && file < 8 && rank >= 0 && rank < 8 {
                table[sq] |= 1 << (rank * 8 + file);
            }
            i += 1;
        }
        sq += 1;
    }
    table
}

/// Ray directions as (file, rank) steps. Even entries are the rook's, odd ones the bishop's.
const DIRECTIONS: [(i32, i32); 8] = [(0, 1), (1, 1), (1, 0), (1, -1), (0, -1), (-1, -1), (-1, 0), (-1, 1)];

const fn rays() -> [[Bb; 64]; 8] {
    let mut table = [[0; 64]; 8];
    let mut d = 0;
    while d < 8 {
        let mut sq = 0;
        while sq < 64 {
            let (mut file, mut rank) = (sq as i32 % 8 + DIRECTIONS[d].0, sq as i32 / 8 + DIRECTIONS[d].1);
            while file >= 0 && file < 8 && rank >= 0 && rank < 8 {
                table[d][sq] |= 1 << (rank * 8 + file);
                file += DIRECTIONS[d].0;
                rank += DIRECTIONS[d].1;
            }
            sq += 1;
        }
        d += 1;
    }
    table
}

/// Position keys: 12 x 64 piece squares, 4 castling rights, 8 en passant files, the side to move.
const fn key_table() -> [u64; 781] {
    let mut table = [0; 781];
    let (mut state, mut i) = (0x0C4E_55AA_2026_0001u64, 0);
    while i < 781 {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        table[i] = z ^ (z >> 31);
        i += 1;
    }
    table
}

/// The castling rights that survive a move from or to each square.
const fn rights_kept() -> [u8; 64] {
    let mut table = [15; 64];
    table[0] = 15 & !WHITE_QUEENSIDE;
    table[4] = 15 & !(WHITE_KINGSIDE | WHITE_QUEENSIDE);
    table[7] = 15 & !WHITE_KINGSIDE;
    table[56] = 15 & !BLACK_QUEENSIDE;
    table[60] = 15 & !(BLACK_KINGSIDE | BLACK_QUEENSIDE);
    table[63] = 15 & !BLACK_KINGSIDE;
    table
}

static KNIGHT_ATTACKS: [Bb; 64] = leaper(&[(1, 2), (2, 1), (2, -1), (1, -2), (-1, -2), (-2, -1), (-2, 1), (-1, 2)]);
static KING_ATTACKS: [Bb; 64] = leaper(&DIRECTIONS);
/// The squares a pawn of each colour attacks from each square.
static PAWN_ATTACKS: [[Bb; 64]; 2] = [leaper(&[(-1, 1), (1, 1)]), leaper(&[(-1, -1), (1, -1)])];
static RAYS: [[Bb; 64]; 8] = rays();
static KEYS: [u64; 781] = key_table();
static RIGHTS_KEPT: [u8; 64] = rights_kept();

fn ray_attacks(sq: usize, direction: usize, occupied: Bb) -> Bb {
    let ray = RAYS[direction][sq];
    let blockers = ray & occupied;
    if blockers == 0 {
        return ray;
    }
    // Directions 0, 1, 2 and 7 run towards higher squares, so their nearest blocker is the lowest bit.
    let nearest =
        if matches!(direction, 0 | 1 | 2 | 7) { blockers.trailing_zeros() } else { 63 - blockers.leading_zeros() };
    ray ^ RAYS[direction][nearest as usize]
}

pub fn rook_attacks(sq: usize, occupied: Bb) -> Bb {
    ray_attacks(sq, 0, occupied)
        | ray_attacks(sq, 2, occupied)
        | ray_attacks(sq, 4, occupied)
        | ray_attacks(sq, 6, occupied)
}

pub fn bishop_attacks(sq: usize, occupied: Bb) -> Bb {
    ray_attacks(sq, 1, occupied)
        | ray_attacks(sq, 3, occupied)
        | ray_attacks(sq, 5, occupied)
        | ray_attacks(sq, 7, occupied)
}

/// The squares of a bitboard, lowest first.
pub fn squares(mut bb: Bb) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        (bb != 0).then(|| {
            let sq = bb.trailing_zeros() as usize;
            bb &= bb - 1;
            sq
        })
    })
}

pub fn square_name(sq: usize) -> String {
    format!("{}{}", (b'a' + (sq % 8) as u8) as char, sq / 8 + 1)
}

fn parse_square(text: &str) -> Option<usize> {
    match text.as_bytes() {
        [file @ b'a'..=b'h', rank @ b'1'..=b'8'] => Some(((rank - b'1') * 8 + (file - b'a')) as usize),
        _ => None,
    }
}

/// A move: the squares it leaves and reaches and, for a promotion, the new piece type (else 0).
/// Castling is the king's two-square move.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Move {
    pub from: u8,
    pub to: u8,
    pub promotion: u8,
}

impl Move {
    /// UCI notation: `e2e4`, `e7e8q`, `e1g1`.
    pub fn uci(self) -> String {
        let mut text = square_name(self.from as usize) + &square_name(self.to as usize);
        if self.promotion != 0 {
            text.push(LETTERS[self.promotion as usize]);
        }
        text
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Board {
    /// Occupied squares by piece type, both colours.
    pub pieces: [Bb; 6],
    /// Occupied squares by colour.
    pub colors: [Bb; 2],
    /// The colour to move.
    pub turn: usize,
    pub castling: u8,
    /// The square behind a pawn that has just advanced two squares, whether or not it can be captured
    /// there; else `NO_SQUARE`.
    pub ep: u8,
    /// Plies since the last capture or pawn move.
    pub halfmove: u32,
    pub fullmove: u32,
}

impl Default for Board {
    fn default() -> Board {
        Board::start()
    }
}

impl Board {
    /// The starting position.
    pub fn start() -> Board {
        Board {
            pieces: [
                0x00FF_0000_0000_FF00,
                0x4200_0000_0000_0042,
                0x2400_0000_0000_0024,
                0x8100_0000_0000_0081,
                0x0800_0000_0000_0008,
                0x1000_0000_0000_0010,
            ],
            colors: [0xFFFF, 0xFFFF << 48],
            turn: WHITE,
            castling: 15,
            ep: NO_SQUARE,
            halfmove: 0,
            fullmove: 1,
        }
    }

    pub fn occupied(&self) -> Bb {
        self.colors[WHITE] | self.colors[BLACK]
    }

    /// The colour and type of the piece on a square.
    pub fn piece_at(&self, sq: usize) -> Option<(usize, usize)> {
        let bit = 1 << sq;
        let color = if self.colors[WHITE] & bit != 0 {
            WHITE
        } else if self.colors[BLACK] & bit != 0 {
            BLACK
        } else {
            return None;
        };
        (0..6).find(|&piece| self.pieces[piece] & bit != 0).map(|piece| (color, piece))
    }

    fn piece_type(&self, sq: usize) -> usize {
        self.piece_at(sq).expect("a piece on the square").1
    }

    pub fn king_square(&self, color: usize) -> usize {
        (self.pieces[KING] & self.colors[color]).trailing_zeros() as usize
    }

    /// The pieces of `color` that attack a square (pinned pieces included), with `occupied` blocking.
    fn attackers_through(&self, color: usize, sq: usize, occupied: Bb) -> Bb {
        let straight = self.pieces[ROOK] | self.pieces[QUEEN];
        let diagonal = self.pieces[BISHOP] | self.pieces[QUEEN];
        (KING_ATTACKS[sq] & self.pieces[KING]
            | KNIGHT_ATTACKS[sq] & self.pieces[KNIGHT]
            | rook_attacks(sq, occupied) & straight
            | bishop_attacks(sq, occupied) & diagonal
            | PAWN_ATTACKS[1 - color][sq] & self.pieces[PAWN])
            & self.colors[color]
    }

    /// The pieces of `color` that attack a square, pinned pieces included.
    pub fn attackers(&self, color: usize, sq: usize) -> Bb {
        self.attackers_through(color, sq, self.occupied())
    }

    pub fn is_attacked(&self, by: usize, sq: usize) -> bool {
        self.attackers(by, sq) != 0
    }

    /// Whether the side to move is in check.
    pub fn in_check(&self) -> bool {
        self.is_attacked(1 - self.turn, self.king_square(self.turn))
    }

    /// Whether a move of the side to move is an en passant capture.
    pub fn is_en_passant(&self, m: Move) -> bool {
        m.to == self.ep && self.pieces[PAWN] >> m.from & 1 == 1 && m.from % 8 != m.to % 8
    }

    pub fn is_capture(&self, m: Move) -> bool {
        self.colors[1 - self.turn] >> m.to & 1 == 1 || self.is_en_passant(m)
    }

    /// Whether a legal move checks the other side.
    pub fn gives_check(&self, m: Move) -> bool {
        let mut next = *self;
        next.play(m);
        next.in_check()
    }

    /// Plays a pseudo-legal move of the side to move.
    pub fn play(&mut self, m: Move) {
        let (us, them) = (self.turn, 1 - self.turn);
        let (from, to) = (m.from as usize, m.to as usize);
        let piece = self.piece_type(from);
        let (from_bit, to_bit) = (1u64 << from, 1u64 << to);
        let mut zeroing = piece == PAWN;
        if self.colors[them] & to_bit != 0 {
            let captured = self.piece_type(to);
            self.pieces[captured] ^= to_bit;
            self.colors[them] ^= to_bit;
            zeroing = true;
        } else if self.is_en_passant(m) {
            let pawn = 1u64 << if us == WHITE { to - 8 } else { to + 8 };
            self.pieces[PAWN] ^= pawn;
            self.colors[them] ^= pawn;
        }
        self.pieces[piece] ^= from_bit;
        self.pieces[if m.promotion != 0 { m.promotion as usize } else { piece }] |= to_bit;
        self.colors[us] ^= from_bit | to_bit;
        if piece == KING && from.abs_diff(to) == 2 {
            let rook = if to > from {
                1u64 << (from + 3) | 1u64 << (from + 1)
            } else {
                1u64 << (from - 4) | 1u64 << (from - 1)
            };
            self.pieces[ROOK] ^= rook;
            self.colors[us] ^= rook;
        }
        self.castling &= RIGHTS_KEPT[from] & RIGHTS_KEPT[to];
        self.ep = if piece == PAWN && from.abs_diff(to) == 16 { ((from + to) / 2) as u8 } else { NO_SQUARE };
        self.halfmove = if zeroing { 0 } else { self.halfmove + 1 };
        self.fullmove += us as u32;
        self.turn = them;
    }

    fn pseudo_legal_moves(&self, out: &mut Vec<Move>) {
        let (us, them) = (self.turn, 1 - self.turn);
        let (own, occupied) = (self.colors[us], self.occupied());
        let mut push = |from: usize, targets: Bb| {
            out.extend(squares(targets).map(|to| Move { from: from as u8, to: to as u8, promotion: 0 }));
        };
        for from in squares(self.pieces[KNIGHT] & own) {
            push(from, KNIGHT_ATTACKS[from] & !own);
        }
        for from in squares(self.pieces[BISHOP] & own) {
            push(from, bishop_attacks(from, occupied) & !own);
        }
        for from in squares(self.pieces[ROOK] & own) {
            push(from, rook_attacks(from, occupied) & !own);
        }
        for from in squares(self.pieces[QUEEN] & own) {
            push(from, (rook_attacks(from, occupied) | bishop_attacks(from, occupied)) & !own);
        }
        let king = self.king_square(us);
        push(king, KING_ATTACKS[king] & !own);

        let (forward, start_rank, last_rank): (i32, usize, usize) = if us == WHITE { (8, 1, 7) } else { (-8, 6, 0) };
        let ep = if self.ep == NO_SQUARE { 0 } else { 1u64 << self.ep };
        for from in squares(self.pieces[PAWN] & own) {
            let mut targets = PAWN_ATTACKS[us][from] & (self.colors[them] | ep);
            let ahead = (from as i32 + forward) as usize;
            if occupied >> ahead & 1 == 0 {
                targets |= 1 << ahead;
                let two = (ahead as i32 + forward) as usize;
                if from / 8 == start_rank && occupied >> two & 1 == 0 {
                    targets |= 1 << two;
                }
            }
            for to in squares(targets) {
                if to / 8 == last_rank {
                    out.extend((KNIGHT..=QUEEN).map(|p| Move { from: from as u8, to: to as u8, promotion: p as u8 }));
                } else {
                    out.push(Move { from: from as u8, to: to as u8, promotion: 0 });
                }
            }
        }

        // Castling: the right, an empty path, and a king that is not in check and crosses no attacked
        // square. Its destination is checked with every other move, in `legal_moves`.
        let (kingside, queenside) =
            if us == WHITE { (WHITE_KINGSIDE, WHITE_QUEENSIDE) } else { (BLACK_KINGSIDE, BLACK_QUEENSIDE) };
        if self.castling & (kingside | queenside) != 0 && !self.is_attacked(them, king) {
            if self.castling & kingside != 0
                && occupied & (0b11 << (king + 1)) == 0
                && !self.is_attacked(them, king + 1)
            {
                out.push(Move { from: king as u8, to: king as u8 + 2, promotion: 0 });
            }
            if self.castling & queenside != 0
                && occupied & (0b111 << (king - 3)) == 0
                && !self.is_attacked(them, king - 1)
            {
                out.push(Move { from: king as u8, to: king as u8 - 2, promotion: 0 });
            }
        }
    }

    /// Every legal move of the side to move, in no particular order.
    pub fn legal_moves(&self) -> Vec<Move> {
        let mut moves = Vec::with_capacity(48);
        self.pseudo_legal_moves(&mut moves);
        moves.retain(|&m| {
            let mut next = *self;
            next.play(m);
            !next.is_attacked(next.turn, next.king_square(self.turn))
        });
        moves
    }

    /// Whether neither side can ever give mate (the rule of python-chess and of engine matches): a lone
    /// king, a king with one knight against queens only, or bishops all on one colour without pawns or
    /// knights on the board.
    pub fn insufficient_material(&self) -> bool {
        (0..2).all(|color| {
            let own = self.colors[color];
            if own & (self.pieces[PAWN] | self.pieces[ROOK] | self.pieces[QUEEN]) != 0 {
                return false;
            }
            if own & self.pieces[KNIGHT] != 0 {
                return own.count_ones() <= 2 && self.colors[1 - color] & !self.pieces[KING] & !self.pieces[QUEEN] == 0;
            }
            if own & self.pieces[BISHOP] != 0 {
                let bishops = self.pieces[BISHOP];
                let one_colour = bishops & DARK_SQUARES == 0 || bishops & !DARK_SQUARES == 0;
                return one_colour && self.pieces[PAWN] == 0 && self.pieces[KNIGHT] == 0;
            }
            true
        })
    }

    /// A 64-bit key of the position for repetition: pieces, side to move, castling rights and the en
    /// passant file when a pawn stands ready to capture there (legal or not), as in Polyglot books.
    pub fn key(&self) -> u64 {
        let mut key = 0;
        for color in 0..2 {
            for piece in 0..6 {
                for sq in squares(self.pieces[piece] & self.colors[color]) {
                    key ^= KEYS[(color * 6 + piece) * 64 + sq];
                }
            }
        }
        for right in 0..4 {
            if self.castling >> right & 1 == 1 {
                key ^= KEYS[768 + right];
            }
        }
        if self.ep != NO_SQUARE {
            let ep = self.ep as usize;
            if PAWN_ATTACKS[1 - self.turn][ep] & self.pieces[PAWN] & self.colors[self.turn] != 0 {
                key ^= KEYS[772 + ep % 8];
            }
        }
        if self.turn == BLACK {
            key ^= KEYS[780];
        }
        key
    }

    /// The en passant square, when capturing there is legal.
    pub fn legal_en_passant(&self) -> Option<usize> {
        (self.ep != NO_SQUARE && self.legal_moves().iter().any(|&m| self.is_en_passant(m))).then_some(self.ep as usize)
    }

    /// The position without its move counters (pieces, side to move, castling, legal en passant):
    /// the first four fields of the FEN, which is also an EPD.
    pub fn epd(&self) -> String {
        let mut text = String::new();
        for rank in (0..8).rev() {
            let mut empty = 0;
            for file in 0..8 {
                match self.piece_at(rank * 8 + file) {
                    None => empty += 1,
                    Some((color, piece)) => {
                        if empty > 0 {
                            text.push_str(&empty.to_string());
                            empty = 0;
                        }
                        text.push(if color == WHITE { LETTERS[piece].to_ascii_uppercase() } else { LETTERS[piece] });
                    }
                }
            }
            if empty > 0 {
                text.push_str(&empty.to_string());
            }
            if rank > 0 {
                text.push('/');
            }
        }
        text.push_str(if self.turn == WHITE { " w " } else { " b " });
        if self.castling == 0 {
            text.push('-');
        }
        for (right, letter) in ['K', 'Q', 'k', 'q'].into_iter().enumerate() {
            if self.castling >> right & 1 == 1 {
                text.push(letter);
            }
        }
        text.push(' ');
        text.push_str(&self.legal_en_passant().map_or("-".into(), square_name));
        text
    }

    pub fn fen(&self) -> String {
        format!("{} {} {}", self.epd(), self.halfmove, self.fullmove)
    }

    /// Parses a FEN, or an EPD (no move counters). Castling rights without the king and rook in place
    /// are dropped; a position where the side that just moved is in check is refused.
    pub fn from_fen(text: &str) -> Result<Board, String> {
        let fields: Vec<&str> = text.split_whitespace().collect();
        if fields.len() < 4 {
            return Err(format!("a FEN needs at least four fields: {text:?}"));
        }
        let mut board =
            Board { pieces: [0; 6], colors: [0; 2], turn: WHITE, castling: 0, ep: NO_SQUARE, halfmove: 0, fullmove: 1 };
        let ranks: Vec<&str> = fields[0].split('/').collect();
        if ranks.len() != 8 {
            return Err(format!("a FEN board has eight ranks: {:?}", fields[0]));
        }
        for (i, row) in ranks.iter().enumerate() {
            let (rank, mut file) = (7 - i, 0);
            for c in row.chars() {
                if let Some(skip) = c.to_digit(10) {
                    file += skip as usize;
                } else {
                    let piece = LETTERS.iter().position(|&l| l == c.to_ascii_lowercase());
                    let (Some(piece), true) = (piece, file < 8) else {
                        return Err(format!("bad FEN rank {row:?}"));
                    };
                    board.pieces[piece] |= 1 << (rank * 8 + file);
                    board.colors[if c.is_ascii_uppercase() { WHITE } else { BLACK }] |= 1 << (rank * 8 + file);
                    file += 1;
                }
            }
            if file != 8 {
                return Err(format!("bad FEN rank {row:?}"));
            }
        }
        board.turn = match fields[1] {
            "w" => WHITE,
            "b" => BLACK,
            other => return Err(format!("the side to move is w or b, got {other:?}")),
        };
        if (0..2).any(|color| (board.pieces[KING] & board.colors[color]).count_ones() != 1) {
            return Err("each side needs exactly one king".into());
        }
        for c in fields[2].chars() {
            let (right, king, rook) = match c {
                'K' => (WHITE_KINGSIDE, 4, 7),
                'Q' => (WHITE_QUEENSIDE, 4, 0),
                'k' => (BLACK_KINGSIDE, 60, 63),
                'q' => (BLACK_QUEENSIDE, 60, 56),
                '-' => continue,
                other => return Err(format!("unknown castling right {other:?}")),
            };
            let color = if c.is_ascii_uppercase() { WHITE } else { BLACK };
            if board.piece_at(king) == Some((color, KING)) && board.piece_at(rook) == Some((color, ROOK)) {
                board.castling |= right;
            }
        }
        if fields[3] != "-" {
            let ep = parse_square(fields[3]).ok_or_else(|| format!("bad en passant square {:?}", fields[3]))?;
            // Keep it only where a pawn of the side that just moved stands in front of it.
            let (rank, pawn) = if board.turn == WHITE { (5, ep.wrapping_sub(8)) } else { (2, ep + 8) };
            if ep / 8 == rank && board.piece_at(pawn) == Some((1 - board.turn, PAWN)) && board.piece_at(ep).is_none() {
                board.ep = ep as u8;
            }
        }
        if let Some(text) = fields.get(4) {
            board.halfmove = text.parse().map_err(|_| format!("bad halfmove clock {text:?}"))?;
        }
        if let Some(text) = fields.get(5) {
            board.fullmove = text.parse().map_err(|_| format!("bad move number {text:?}"))?;
        }
        if board.is_attacked(board.turn, board.king_square(1 - board.turn)) {
            return Err("the side that is not to move is in check".into());
        }
        Ok(board)
    }

    /// Parses a move in standard algebraic notation (`e4`, `Nxd4`, `O-O`, `exd8=Q+`) among the legal moves.
    pub fn parse_san(&self, san: &str) -> Result<Move, String> {
        let legal = self.legal_moves();
        let text = san.trim_end_matches(['+', '#', '!', '?']);
        let found: Vec<Move> = if matches!(text, "O-O" | "O-O-O" | "0-0" | "0-0-0") {
            let file = if text.len() == 3 { 6 } else { 2 };
            let castles =
                |m: &Move| m.from.abs_diff(m.to) == 2 && m.to % 8 == file && self.pieces[KING] >> m.from & 1 == 1;
            legal.into_iter().filter(castles).collect()
        } else {
            let (text, promotion) = match text.split_once('=') {
                Some((head, piece)) => {
                    let piece = LETTERS[1..5].iter().position(|&l| piece == l.to_ascii_uppercase().to_string());
                    (head, piece.ok_or_else(|| format!("bad promotion in {san:?}"))? + 1)
                }
                None => (text, 0),
            };
            let split = text.len().checked_sub(2).filter(|&i| text.is_char_boundary(i));
            let (head, to) = split.map(|i| text.split_at(i)).ok_or_else(|| format!("bad move {san:?}"))?;
            let to = parse_square(to).ok_or_else(|| format!("bad destination in {san:?}"))?;
            let piece =
                head.chars().next().and_then(|c| LETTERS.iter().position(|&l| c == l.to_ascii_uppercase() && l != 'p'));
            let (mut file, mut rank) = (None, None);
            for c in head.chars().skip(piece.is_some() as usize) {
                match c {
                    'a'..='h' => file = Some(c as u8 - b'a'),
                    '1'..='8' => rank = Some(c as u8 - b'1'),
                    'x' => {}
                    _ => return Err(format!("bad move {san:?}")),
                }
            }
            let fits = |m: &Move| {
                m.to as usize == to
                    && m.promotion as usize == promotion
                    && self.pieces[piece.unwrap_or(PAWN)] >> m.from & 1 == 1
                    && file.is_none_or(|f| m.from % 8 == f)
                    && rank.is_none_or(|r| m.from / 8 == r)
            };
            legal.into_iter().filter(fits).collect()
        };
        match found.as_slice() {
            [m] => Ok(*m),
            [] => Err(format!("{san:?} is not legal in {}", self.fen())),
            _ => Err(format!("{san:?} is ambiguous in {}", self.fen())),
        }
    }
}

/// Eight lines, rank 8 first: `r n b q k b n r`, white in capitals, `.` for an empty square.
impl std::fmt::Display for Board {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        for rank in (0..8).rev() {
            let row: Vec<String> = (0..8)
                .map(|file| match self.piece_at(rank * 8 + file) {
                    None => ".".into(),
                    Some((WHITE, piece)) => LETTERS[piece].to_ascii_uppercase().to_string(),
                    Some((_, piece)) => LETTERS[piece].to_string(),
                })
                .collect();
            write!(f, "{}{}", row.join(" "), if rank > 0 { "\n" } else { "" })?;
        }
        Ok(())
    }
}
