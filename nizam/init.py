from pathlib import Path

from .template import TEMPLATE


def init_nizam_template(path="Nizam.json"):
    Path(path).write_text(TEMPLATE.dump() + "\n", encoding="utf-8")
