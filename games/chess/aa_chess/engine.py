"""Fixed-budget Stockfish over UCI (python-chess's `chess.engine`).

Every search is limited by **nodes**, runs on one thread, and starts from a cleared hash table
(`ucinewgame`), so a result depends only on the position, its move history and the node budget: not
on the clock, the machine's speed or earlier searches. Stockfish is optional; nothing here is
imported unless a setting or a tool asks for it.
"""

from __future__ import annotations

import os
import shutil

import chess
import chess.engine

from .game import CP_LIMIT


def find_stockfish(option: str = "") -> str:
    """The Stockfish binary: the `stockfish` simulator option, $AA_CHESS_STOCKFISH,
    target/stockfish/stockfish in the repository (tools/fetch-stockfish.sh), then $PATH."""
    root = os.environ.get("AA_CHESS_ROOT", os.path.join(os.path.dirname(__file__), "..", "..", ".."))
    for path in (option, os.environ.get("AA_CHESS_STOCKFISH", "")):  # an explicit choice must exist
        if path:
            if os.path.isfile(path) and os.access(path, os.X_OK):
                return os.path.abspath(path)
            raise ValueError(f"Stockfish binary not found or not executable: {path}")
    local = os.path.join(root, "target/stockfish/stockfish")
    if os.path.isfile(local) and os.access(local, os.X_OK):
        return os.path.abspath(local)
    found = shutil.which("stockfish")
    if found:
        return found
    raise ValueError(
        "Stockfish is needed (settings reference = \"stockfish\" or analysis_nodes > 0) but was not found. "
        "Run games/chess/tools/fetch-stockfish.sh, install it on PATH, or set AA_CHESS_STOCKFISH; "
        "or use reference = \"greedy\" and analysis_nodes = 0."
    )


class Stockfish:
    def __init__(self, path: str, hash_mb: int = 16):
        self.path = path
        self.engine = chess.engine.SimpleEngine.popen_uci(path)
        self.engine.configure({"Threads": 1, "Hash": hash_mb, "UCI_ShowWDL": True})
        self.name = self.engine.id.get("name", "unknown")

    def best_move(self, board: chess.Board, nodes: int) -> chess.Move:
        return self.engine.play(board, chess.engine.Limit(nodes=nodes), game=object()).move

    def analyse(self, board: chess.Board, nodes: int) -> dict:
        """Score of a position that is not over, for the side to move."""
        info = self.engine.analyse(board, chess.engine.Limit(nodes=nodes), game=object())
        score = info["score"].pov(board.turn)
        cp = max(-CP_LIMIT, min(CP_LIMIT, score.score(mate_score=CP_LIMIT)))
        wdl = info.get("wdl")
        pv = info.get("pv") or []
        return {
            "cp": cp,
            "mate": score.mate(),
            "expected_score": wdl.pov(board.turn).expectation() if wdl is not None else None,
            "wdl": list(wdl.pov(board.turn)) if wdl is not None else None,
            "best_move": pv[0].uci() if pv else None,
            "pv": [move.uci() for move in pv],
            "depth": info.get("depth"),
            "nodes": info.get("nodes"),
        }

    def centipawns(self, board: chess.Board, nodes: int) -> int:
        return self.analyse(board, nodes)["cp"]

    def close(self) -> None:
        try:
            self.engine.quit()
        except Exception:
            self.engine.close()
