"""High-level Python command line interface."""

import csv
import json
import sys
from pathlib import Path

from . import Engine
from .args import build_parser
from .init import init_nizam_template


def _write(text, output):
    if output:
        Path(output).write_text(text, encoding="utf-8")
    else:
        sys.stdout.write(text)


def _run(args):
    engine = Engine(args.template)
    try:
        execution = engine.run_with(
            workers=getattr(args, "workers", None),
            sequential=getattr(args, "sequential", False),
            timeout=getattr(args, "timeout", None),
            cancel_dependents=getattr(args, "cancel_dependents", None),
        )
    except RuntimeError as error:
        print(f"nizam: {error}", file=sys.stderr)
        return 2
    return execution


def main(argv=None):
    parser = build_parser()
    args = parser.parse_args(argv)
    if args.command == "init":
        try:
            destination = Path(args.output)
            if destination.exists():
                print(f"nizam: {destination} already exists", file=sys.stderr)
                return 2
            init_nizam_template(destination)
            print(f"created {destination}")
            return 0
        except OSError as error:
            print(f"nizam: cannot create template: {error}", file=sys.stderr)
            return 2

    try:
        if args.command == "check":
            schedule = Engine(args.template).check()
            print(f"valid: {len(schedule['order'])} task(s), {len(schedule['levels'])} level(s)")
            return 0
        if args.command == "graph":
            dot = Engine(args.template).graph()
            _write(dot, args.output)
            return 0

        execution = _run(args)
        if isinstance(execution, int):
            return execution
        if args.command == "run":
            for result in execution.results:
                print(f"{result.task_id}: {result.state} ({result.duration_ms} ms)")
            return 130 if execution.interrupted else (0 if execution.succeeded else 1)

        stats = execution.stats
        if args.format == "json":
            content = json.dumps(stats, indent=2) + "\n"
        else:
            fields = list(stats)
            rows = [stats]
            from io import StringIO
            stream = StringIO()
            writer = csv.DictWriter(stream, fieldnames=fields)
            writer.writeheader()
            writer.writerows(rows)
            content = stream.getvalue()
        _write(content, args.output)
        return 130 if execution.interrupted else (0 if execution.succeeded else 1)
    except KeyboardInterrupt:
        print("nizam: interrupted", file=sys.stderr)
        return 130
    except (OSError, RuntimeError, ValueError) as error:
        print(f"nizam: {error}", file=sys.stderr)
        return 2
