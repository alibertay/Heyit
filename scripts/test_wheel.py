"""Exercise the binary installer without a compiler or checkout on PATH."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import venv

name = "heyit"
wheel_dir = Path(sys.argv[1]).resolve()
joint = Path(sys.argv[3]).resolve() if sys.argv[2:3] == ["--joint"] else None
previous = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 and not joint else None
with tempfile.TemporaryDirectory(prefix="wheel ölçüm ") as folder:
    venv.EnvBuilder(with_pip=True).create(folder)
    binary = Path(folder) / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
    paths = [str(binary.parent)]
    if os.name == "nt":
        paths.append(os.path.join(os.environ["SystemRoot"], "System32"))
    env = dict(os.environ, PATH=os.pathsep.join(paths), PYTHONNOUSERSITE="1")
    env.pop("PYTHONPATH", None)

    def run(*args):
        subprocess.run([str(binary), *args], cwd=folder, env=env, check=True)

    def pip(*args):
        run("-m", "pip", "--disable-pip-version-check", *args)

    if name == "yalqun":
        pip("install", "--only-binary=:all:", "numpy>=1.24")
    if previous:
        pip("install", "--only-binary=:all:", str(previous))
        run("-c", "import " + name)
    pip("install", "--upgrade", "--no-index", "--only-binary=:all:", "--find-links", str(wheel_dir), name)
    pip("check")
    run(str(Path(__file__).resolve().with_name("verify_release.py")), "--installed")
    pip("uninstall", "-y", name)
    run("-c", f"import importlib.util; assert importlib.util.find_spec('{name}') is None")
    pip("install", "--no-index", "--only-binary=:all:", "--find-links", str(wheel_dir), name)
    pip("check")
    run("-c", "import " + name)
    if joint:
        pip("install", "--only-binary=:all:", "numpy>=1.24")
        companion = "yalqun" if name == "heyit" else "heyit"
        pip("install", "--no-index", "--only-binary=:all:", "--find-links", str(joint), companion)
        pip("check")
        run(str(Path(__file__).resolve().with_name("verify_release.py")), "--installed", "--joint")
