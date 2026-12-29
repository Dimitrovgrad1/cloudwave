"""Bundle UCRT64 libraries and resources, portable archive and Inno Setup.

Native builds use ntldd. Cross-builds use objdump and require an isolated
WINEPREFIX with Inno Setup and ISCC set to the absolute path of ISCC.exe.
"""

import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess
from tempfile import TemporaryDirectory
import tomllib
import zipfile

import certifi

NATIVE = os.name == "nt"
ROOT = Path(__file__).resolve().parents[1]
DIST = ROOT / "dist"


def win_path(path):
    if NATIVE:
        return str(path.resolve())
    return subprocess.check_output(["winepath", "-w", str(path.resolve())], text=True).strip()


def wine_cmd(executable):
    return [executable] if NATIVE else ["wine", executable]


def iscc():
    if "ISCC" in os.environ:
        return Path(os.environ["ISCC"])
    if shutil.which("ISCC.exe"):
        return Path(shutil.which("ISCC.exe"))
    for base in ("ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"):
        if base in os.environ:
            folder = Path(os.environ[base])
            if base == "LOCALAPPDATA":
                folder /= "Programs"
            for version in (7, 6):
                exe = folder / f"Inno Setup {version}" / "ISCC.exe"
                if exe.exists():
                    return exe
    raise RuntimeError("Set ISCC to the path to Inno Setup's ISCC.exe")


def imports(path, prefix):
    # Traverse only the UCRT64 dependency tree, never copy DLLs from System32
    # or other directories that happen to be on the runner's PATH.
    if NATIVE:
        cmd = [prefix / "bin/ntldd.exe", path]
        pattern = r"^\s*([^\s/\\]+\.dll)\s"
    else:
        cmd = ["objdump", "-p", path]
        pattern = r"^\s*DLL Name: ([^\s/\\]+\.dll)"
    # objdump translates "DLL Name" when the build host uses another locale.
    output = subprocess.check_output(cmd, errors="replace", text=True,
                                     env={**os.environ, "LC_ALL": "C"})
    names = re.findall(pattern, output, re.I | re.M)
    if not names and path.suffix.lower() == ".exe":
        raise RuntimeError(f"No imports detected in {path}")
    return names


def bundle_dlls(stage, prefix):
    libraries = {p.name.lower(): p for p in (prefix / "bin").glob("*.dll")}
    if NATIVE:
        system = Path(os.environ["SystemRoot"]) / "System32"
    else:
        system = Path(os.environ["WINEPREFIX"]) / "drive_c/windows/system32"
    system_names = {p.name.lower() for p in system.glob("*.dll")}
    todo = list(stage.glob("*.exe")) + list(stage.rglob("*.dll"))
    visited = {p.name.lower() for p in stage.glob("*.dll")}
    missing = set()
    while todo:
        path = todo.pop()
        for dll in imports(path, prefix):
            key = dll.lower()
            if key in visited or key.startswith(("api-ms-win-", "ext-ms-win-")):
                continue
            visited.add(key)
            if key in libraries:
                lib = libraries[key]
                shutil.copyfile(lib, stage / lib.name)
                todo.append(lib)
            elif key not in system_names:
                missing.add(dll)
    if missing:
        raise RuntimeError(f"Unresolved imports: {sorted(missing)}")
    for dll in ("libgtk-4-1.dll", "libmpv-2.dll"):
        if not (stage / dll).is_file():
            raise RuntimeError(f"Missing library {dll}")


def gtk_runtime(stage, prefix):
    for path in ("share/icons/Adwaita", "share/icons/AdwaitaLegacy",
                 "share/glib-2.0/schemas", "share/locale/ru", "share/licenses"):
        if (prefix / path).is_dir():
            shutil.copytree(prefix / path, stage / path)
    hicolor = stage / "share/icons/hicolor"
    icons = hicolor / "scalable/apps"
    icons.mkdir(parents=True)
    shutil.copyfile(prefix / "share/icons/hicolor/index.theme", hicolor / "index.theme")
    shutil.copyfile(ROOT / "assets/icons/cloudwave.svg", icons / "io.github.cloudwave.svg")
    schemas = stage / "share/glib-2.0/schemas"
    subprocess.run(["glib-compile-schemas", "--strict", schemas], check=True)

    for folder in ("lib/gdk-pixbuf-2.0/2.10.0/loaders", "lib/gio/modules"):
        (stage / folder).mkdir(parents=True)
        for lib in (prefix / folder).glob("*.dll"):
            shutil.copyfile(lib, stage / folder / lib.name)
    query = prefix / "bin/gdk-pixbuf-query-loaders.exe"
    raw = subprocess.check_output(wine_cmd(query))
    # Windows resolves these relative to the application, not the build machine.
    lines = [line for line in raw.splitlines() if not line.startswith(b"#")]
    for ext in (b"png", b"jpeg", b"svg"):
        if not any(line.startswith(b'"' + ext + b'" ') for line in lines):
            raise RuntimeError(f"Missing image loader {ext}")
    if any(b":\\" in line for line in lines):
        raise RuntimeError("Non-relocatable pixbuf loader paths")
    (stage / "lib/gdk-pixbuf-2.0/2.10.0/loaders.cache").write_bytes(b"\n".join(lines) + b"\n")


def sign(path):
    thumbprint = os.environ.get("CLOUDWAVE_SIGN_THUMBPRINT", "").strip()
    if not thumbprint:
        return
    if not NATIVE or not re.fullmatch(r"[a-fA-F0-9]{40}", thumbprint):
        raise RuntimeError("Signing requires native Windows and a valid certificate thumbprint")
    tool = shutil.which("signtool.exe")
    if not tool:
        sdk = Path(os.environ["ProgramFiles(x86)"]) / "Windows Kits/10/bin"
        tool = max(sdk.glob("10.*/x64/signtool.exe"), default=None)
    if not tool:
        raise RuntimeError("Windows SDK SignTool not found")
    subprocess.run([tool, "sign", "/sha1", thumbprint, "/fd", "SHA256",
                    "/tr", "http://timestamp.digicert.com", "/td", "SHA256", path], check=True)
    subprocess.run([tool, "verify", "/pa", "/tw", path], check=True)


def package(binary, prefix):
    version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
    compiler = iscc()
    DIST.mkdir(exist_ok=True)
    with TemporaryDirectory(dir=DIST) as temp:
        stage = Path(temp)
        shutil.copyfile(binary, stage / "CloudWave.exe")
        # GNU WebView2 links the dynamic loader supplied by webview2-com-sys.
        loaders = sorted((binary.parent / "build").glob("webview2-com-sys*/**/out/x64/WebView2Loader.dll"))
        if not loaders:
            raise RuntimeError("Missing WebView2Loader.dll in Cargo build directory")
        shutil.copyfile(loaders[-1], stage / "WebView2Loader.dll")
        shutil.copyfile(prefix / "bin/ffmpeg.exe", stage / "ffmpeg.exe")
        shutil.copyfile(ROOT / "README.md", stage / "README.md")
        bundle = Path(certifi.where()).read_bytes()
        if bundle.count(b"-----BEGIN CERTIFICATE-----") < 50:
            raise RuntimeError("Invalid Mozilla CA bundle")
        (stage / "ca-bundle.crt").write_bytes(bundle)
        gtk_runtime(stage, prefix)
        bundle_dlls(stage, prefix)
        sign(stage / "CloudWave.exe")
        with zipfile.ZipFile(DIST / f"CloudWave_{version}_x64-portable.zip", "w",
                             zipfile.ZIP_DEFLATED, compresslevel=5) as archive:
            for path in sorted(stage.rglob("*")):
                if path.is_file():
                    archive.write(path, "CloudWave/" + path.relative_to(stage).as_posix())
        subprocess.run(wine_cmd(compiler) + [
            "/Q", f"/DAppVersion={version}", f"/DPayload={win_path(stage)}",
            win_path(ROOT / "packaging/cloudwave.iss"),
        ], check=True)
        if not (DIST / f"CloudWave_{version}_x64-setup.exe").is_file():
            raise RuntimeError("Installer not produced")
        sign(DIST / f"CloudWave_{version}_x64-setup.exe")


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("binary", type=Path)
    cli.add_argument("prefix", type=Path)
    args = cli.parse_args()
    package(args.binary.resolve(), args.prefix.resolve())
