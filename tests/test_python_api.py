import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

from nizam import Engine, TaskResult, configure_logging
from nizam import cli


def _template(tmp_path, command="true"):
    path = tmp_path / "template.json"
    path.write_text(json.dumps({"tasks": {"one": {"cmd": command, "weight": 2}}}), encoding="utf-8")
    return path


def _success_command():
    return "cmd /C exit 0" if os.name == "nt" else "true"


def test_engine_check_graph_and_run_exposes_results(tmp_path):
    path = _template(tmp_path, _success_command())
    engine = Engine(str(path))
    checked = engine.check()
    assert checked["order"] == ["one"]
    assert "digraph tasks" in engine.graph()

    execution = engine.run_with(sequential=True)
    assert execution.succeeded
    assert execution.stats["planned_work"] == 2.0
    task = execution.results[0]
    assert isinstance(task, TaskResult)
    assert task.task_id == "one"
    assert task.state == "succeeded"
    assert task.duration_ms >= 0
    assert task.started_offset_ms >= 0
    assert task.ended_offset_ms >= task.started_offset_ms
    assert task.reason is None


def test_configure_logging_is_exported():
    configure_logging(False, "error", None)


def test_module_cli_init_smoke(tmp_path):
    output = tmp_path / "new-template.json"
    result = subprocess.run(
        [sys.executable, "-m", "nizam", "init", "--output", str(output)],
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 0, result.stderr
    body = "\n".join(line.split("//", 1)[0] for line in output.read_text(encoding="utf-8").splitlines())
    assert json.loads(body)["tasks"]


def test_directory_entrypoint_help_smoke():
    entrypoint = Path(__file__).resolve().parents[1] / "nizam"
    result = subprocess.run(
        [sys.executable, str(entrypoint), "-h"],
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 0, result.stderr
    assert "usage: nizam" in result.stdout


def test_python_cli_check_graph_and_report(tmp_path):
    path = _template(tmp_path, _success_command())
    checked = subprocess.run([sys.executable, "-m", "nizam", "check", str(path)], capture_output=True, text=True)
    assert checked.returncode == 0, checked.stderr
    graph = subprocess.run([sys.executable, "-m", "nizam", "graph", str(path)], capture_output=True, text=True)
    assert graph.returncode == 0, graph.stderr
    assert "digraph tasks" in graph.stdout
    report_path = tmp_path / "report.json"
    reported = subprocess.run([sys.executable, "-m", "nizam", "report", str(path), "-o", str(report_path)], capture_output=True, text=True)
    assert reported.returncode == 0, reported.stderr
    assert json.loads(report_path.read_text(encoding="utf-8"))["work_ms"] >= 0


def test_cli_maps_keyboard_interrupt_to_130(monkeypatch, tmp_path, capsys):
    monkeypatch.setattr(cli, "_run", lambda _args: (_ for _ in ()).throw(KeyboardInterrupt()))
    assert cli.main(["run", str(_template(tmp_path))]) == 130
    assert "interrupted" in capsys.readouterr().err


def test_engine_reports_invalid_templates_as_runtime_errors(tmp_path):
    invalid = tmp_path / "invalid.json"
    invalid.write_text("{not json", encoding="utf-8")
    with pytest.raises(RuntimeError, match="cannot load template"):
        Engine(str(invalid)).check()
