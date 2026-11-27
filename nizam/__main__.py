from pathlib import Path
import sys

# `python ./nizam` executes this file without package context, while
# `python -m nizam` already has the project root on sys.path.
package_root = str(Path(__file__).resolve().parent.parent)
sys.path[:] = [package_root] + [entry for entry in sys.path if entry != package_root]

# A legacy extension named `nizam` can be found beside this entry point when
# Python executes the directory directly. Make the package root authoritative.
loaded_package = sys.modules.get("nizam")
if loaded_package is not None and not hasattr(loaded_package, "__path__"):
    del sys.modules["nizam"]

from nizam.cli import main

if __name__ == "__main__":
    raise SystemExit(main())
