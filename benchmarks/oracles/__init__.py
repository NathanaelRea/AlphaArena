"""Offline evaluation of players against solvers and experts (docs/oracles.md).

    python3 -m benchmarks.oracles --help
"""

from .evaluate import Case, case_names, grade_decisions, load_case, read_decisions, run_alphaarena, run_policy
from .interface import SPLITS, Decision, Graded, Labelled, Oracle, Policy, Position, Verdict
from .metrics import grade, summarize
from .oracles import CommandOracle, TicTacToeOracle
from .policies import FirstPolicy, OraclePolicy, RandomPolicy

__all__ = [
    "SPLITS", "Case", "CommandOracle", "Decision", "FirstPolicy", "Graded", "Labelled", "Oracle", "OraclePolicy", "Policy",
    "Position", "RandomPolicy", "TicTacToeOracle", "Verdict", "case_names", "grade", "grade_decisions", "load_case",
    "read_decisions", "run_alphaarena", "run_policy", "summarize",
]  # fmt: skip
