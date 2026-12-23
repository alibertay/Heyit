"""Check candidate metadata, contents and installed examples outside the source tree."""
import argparse
from email.parser import Parser
import hashlib
import importlib
import importlib.metadata
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
NAME = "heyit"
PROJECT = ROOT / "."
EXAMPLES = ROOT / "examples"


def check_source():
    import tomllib  # release coordinator uses 3.13

    def metadata(path):
        return tomllib.loads(path.read_text(encoding="utf-8-sig"))

    version = metadata(PROJECT / "pyproject.toml")["project"]["version"]
    cargo = metadata(ROOT / "Cargo.toml")
    assert cargo.get("workspace", {}).get("package", cargo.get("package"))["version"] == version
    if NAME == "yalqun":
        assert metadata(PROJECT / "Cargo.toml")["package"]["version"] == version
    assert re.fullmatch(r"[0-9]+[.][0-9]+[.][0-9]+", version)
    if os.getenv("GITHUB_REF_TYPE") == "tag":
        assert os.environ["GITHUB_REF_NAME"] == "v" + version
    locked = metadata(ROOT / "Cargo.lock")["package"]
    local = [pkg for pkg in locked if "source" not in pkg]
    assert local and all(pkg["version"] == version for pkg in local), local
    for file in [ROOT / "README.md", PROJECT / "PYPI.md"]:
        body = file.read_text(encoding="utf8")
        for link in re.findall(r"\]\(([^)]+)\)", body):
            if not link.startswith(("https:", "http:", "#", "mailto:")):
                assert (file.parent / link.split("#")[0]).exists(), link
    return version


def check_files(directory, complete):
    version = check_source()
    paths = sorted(directory.iterdir())
    hashes = []
    assert paths, "no distributions"
    for file in paths:
        assert file.name.startswith(f"{NAME}-{version}"), file
        if file.suffix == ".whl":
            with zipfile.ZipFile(file) as archive:
                names = archive.namelist()
                info = next(x for x in names if x.endswith(".dist-info/METADATA"))
                metadata = Parser().parsestr(archive.read(info).decode("utf8"))
            assert NAME + "/__init__.py" in names
            assert any(x.endswith((".so", ".pyd")) for x in names)
            assert any(x.endswith(".dist-info/METADATA") for x in names)

        else:
            assert file.name == f"{NAME}-{version}.tar.gz"
            with tarfile.open(file) as archive:
                names = archive.getnames()
                info = next(x for x in names if x.endswith("/PKG-INFO"))
                metadata = Parser().parsestr(archive.extractfile(info).read().decode("utf8"))
            for suffix in ("Cargo.toml", "Cargo.lock", "pyproject.toml", "PYPI.md", "src/lib.rs"):
                assert any(x.endswith("/" + suffix) for x in names), suffix
        assert metadata["Name"] == NAME and metadata["Version"] == version
        assert set(metadata["Requires-Python"].replace(" ", "").split(",")) == {">=3.9", "<3.14"}
        assert metadata["Description-Content-Type"].startswith("text/markdown")
        assert metadata.get_payload().strip().replace(chr(13), "") == (PROJECT / "PYPI.md").read_text(encoding="utf8").strip()
        if NAME == "heyit":
            assert any(x.endswith("/LICENSE") for x in names)
        for x in names:
            assert not re.search(r"(^|/)([.](env|git|pytest_cache|pypirc)|target|__pycache__|artifacts)(/|$)|[.](key|pem|pfx|sqlite|db|pyc)$", x), x
        hashes.append(hashlib.sha256(file.read_bytes()).hexdigest() + "  " + file.name)
    if complete:
        assert len(paths) == 26
        for version_tag in ("cp39", "cp310", "cp311", "cp312", "cp313"):
            for tag in ("win_amd64", "manylinux_2_28_x86_64", "manylinux_2_28_aarch64",
                        "macosx_.*_arm64", "macosx_.*_x86_64"):
                assert any(re.search(f"-{version_tag}-{version_tag}-.*{tag}[.]whl$", f.name)
                           for f in paths), (version_tag, tag)
    print(*hashes, sep=chr(10))


def installed(joint):
    module = importlib.import_module(NAME)
    assert Path(module.__file__).resolve().is_relative_to(Path(sys.prefix).resolve())
    assert module.__version__ == importlib.metadata.version(NAME)
    assert f'version = "{module.__version__}"' in (PROJECT / "pyproject.toml").read_text(encoding="utf8")
    if NAME == "heyit":
        import qrt
        assert qrt.Circuit is module.Circuit
        for bad in (module.Circuit(21), module.Circuit(1).measure_all()):
            try:
                bad.statevector()
            except module.QrtInvalidInput:
                continue
            raise AssertionError("unsafe export accepted")
    scripts = (ROOT / "scripts/public_examples.txt").read_text().splitlines()
    if joint:
        scripts.append("heyit_yalqun")
    with tempfile.TemporaryDirectory(prefix="QA ölçüm ") as tmp:
        for script in scripts:
            subprocess.run([sys.executable, str(EXAMPLES / (script + ".py"))], cwd=tmp, check=True)
        for path in (PROJECT / "PYPI.md", ROOT / "README.md"):
            snippet = path.read_text(encoding="utf8").split("~~~python")[1].split("~~~")[0]
            subprocess.run([sys.executable, "-I", "-c", snippet], cwd=tmp, check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--dist", type=Path)
    parser.add_argument("--complete", action="store_true")
    parser.add_argument("--installed", action="store_true")
    parser.add_argument("--joint", action="store_true")
    args = parser.parse_args()
    if args.installed:
        installed(args.joint)
    elif args.dist:
        check_files(args.dist, args.complete)
    else:
        print(check_source())
