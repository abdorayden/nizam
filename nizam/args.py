"""Argument parsing for the Python command line interface."""

import argparse
import math


def build_parser():
    parser = argparse.ArgumentParser(prog="nizam", description="Run tasks from a Nizam template")
    subparsers = parser.add_subparsers(dest="command", required=True)
    init = subparsers.add_parser("init", help="create a starter template")
    init.add_argument("--output", default="Nizam.json")
    for name, help_text in (("check", "validate a template"), ("run", "execute a template"),
                            ("graph", "write a dependency graph in DOT format"),
                            ("report", "execute a template and export its report")):
        command = subparsers.add_parser(name, help=help_text)
        command.add_argument("template", nargs="?", default="Nizam.json")
        if name in ("run", "report"):
            command.add_argument("--workers", type=positive_int)
            command.add_argument("--sequential", action="store_true")
            command.add_argument("--timeout", type=positive_float)
            command.add_argument("--cancel-dependents", type=parse_bool)
        if name == "graph":
            command.add_argument("--output", "-o")
        if name == "report":
            command.add_argument("--format", choices=("json", "csv"), default="json")
            command.add_argument("--output", "-o")
    return parser


def positive_int(value):
    parsed = int(value)
    if parsed <= 0:
        raise argparse.ArgumentTypeError("must be a positive integer")
    return parsed


def positive_float(value):
    parsed = float(value)
    if not math.isfinite(parsed) or parsed <= 0:
        raise argparse.ArgumentTypeError("must be a positive number")
    return parsed


def parse_bool(value):
    lowered = value.lower()
    if lowered not in ("true", "false"):
        raise argparse.ArgumentTypeError("expected true or false")
    return lowered == "true"
