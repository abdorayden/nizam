from pathlib import Path
import sys

package_dir = Path(__file__).resolve().parent
package_root = package_dir.parent

# `python ./nizam` executes this file without package context. When the
# development extension is present, put the project root first so the local
# package is used. A wheel-only install has no extension here; in that case
# leave sys.path alone and let the installed package resolve.
has_source_extension = any(package_dir.glob("_core*.so")) or any(
    package_dir.glob("_core*.pyd")
)
if has_source_extension:
    root = str(package_root)
    sys.path[:] = [root] + [entry for entry in sys.path if entry != root]

# A legacy extension named `nizam` can be found beside this entry point when
# Python executes the directory directly. Make the package root authoritative.
loaded_package = sys.modules.get("nizam")
if loaded_package is not None and not hasattr(loaded_package, "__path__"):
    del sys.modules["nizam"]

from nizam.cli import main

if __name__ == "__main__":
    raise SystemExit(main())
