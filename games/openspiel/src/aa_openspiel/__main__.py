"""aa-openspiel: serve an OpenSpiel game over the AlphaArena simulator protocol.

    python -m aa_openspiel --game kuhn_poker --stdio
    python -m aa_openspiel --game othello --socket /tmp/othello.sock [--once]
    python -m aa_openspiel --game tic_tac_toe --encoder tensor --stdio
    python -m aa_openspiel --game leduc_poker --schema
"""

from __future__ import annotations

import argparse
import sys

from .games import load
from .server import serve_socket, serve_stdio
from .sim import Sim


def parse_params(pairs: list[str]) -> dict:
    params = {}
    for pair in pairs:
        key, _, text = pair.partition("=")
        if not _:
            raise SystemExit(f"--param needs KEY=VALUE, got {pair}")
        value: object = text
        if text in ("true", "false"):
            value = text == "true"
        else:
            for cast in (int, float):
                try:
                    value = cast(text)
                    break
                except ValueError:
                    pass
        params[key] = value
    return params


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(prog="aa-openspiel", description=__doc__.split("\n")[0])
    parser.add_argument("--game", required=True, help="OpenSpiel short name, such as kuhn_poker")
    parser.add_argument("--encoder", default="auto", choices=["auto", "entities", "tensor"])
    parser.add_argument("--param", action="append", default=[], metavar="KEY=VALUE", help="OpenSpiel game parameter")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--stdio", action="store_true")
    mode.add_argument("--socket", metavar="PATH")
    mode.add_argument("--schema", action="store_true", help="print the schema and exit")
    parser.add_argument("--once", action="store_true", help="with --socket: exit after the first connection")
    args = parser.parse_args(argv)
    params = parse_params(args.param)

    def make_sim(n_envs: int, options: dict) -> Sim:
        # One spec per simulator: specs cache per-game tables and must not be shared across threads.
        return Sim(load(args.game, params, args.encoder), n_envs, options)

    try:
        schema_json = make_sim(1, {}).schema_json
    except Exception as e:  # noqa: BLE001
        raise SystemExit(f"aa-openspiel: {e}") from None
    if args.schema:
        print(schema_json)
    elif args.stdio:
        serve_stdio(schema_json, make_sim)
    else:
        serve_socket(schema_json, make_sim, args.socket, args.once)


if __name__ == "__main__":
    try:
        main()
    except (BrokenPipeError, KeyboardInterrupt):
        sys.exit(0)
