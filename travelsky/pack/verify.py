"""Audit unpacked Sapphire binaries without relying on the build machine's PATH."""

import argparse
import hashlib
import json
import mmap
import re
from pathlib import Path


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def check_no_fallback(home):
    require(not (home / "ignored").exists(), "an inherited data path was used")
    require(not (home / "Local/OpenCode-Sapphire").exists(), "ZIP used installed storage")
    for base in ("Local", "Roaming"):
        require(not any((home / base).glob("rune-opencode*")), "ZIP used the default Desktop profile")


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def windows(path, arch, runtime, version=None):
    import pefile

    with pefile.PE(str(path), fast_load=True) as pe:
        machine = {"x64": 0x8664, "arm64": 0xAA64}[arch]
        require(pe.FILE_HEADER.Machine == machine, f"{path}: wrong architecture")
        if path.name == "opencode-desktop.exe":
            require(pe.OPTIONAL_HEADER.Subsystem == 2, "expected a Windows GUI launcher")
            require(pe.OPTIONAL_HEADER.SizeOfStackReserve >= 8 * 1024 * 1024, "small launcher stack")
        if path.name == "opencode-desktop.dll":
            pe.parse_data_directories(directories=[0, 2])
            # Rune's thin launcher has its own version, the app version belongs to the DLL.
            require(getattr(pe, "VS_FIXEDFILEINFO", None), "missing Desktop version resource")
            info = pe.VS_FIXEDFILEINFO[0]
            actual = f"{info.FileVersionMS >> 16}.{info.FileVersionMS & 65535}.{info.FileVersionLS >> 16}"
            require(actual == version, f"Desktop DLL version {actual} differs from {version}")
            require(hasattr(pe, "DIRECTORY_ENTRY_EXPORT") and any(
                item.name == b"opencode_desktop_run" for item in pe.DIRECTORY_ENTRY_EXPORT.symbols
            ), "Desktop DLL lacks the launcher's entry point")
        pe.parse_data_directories(directories=[1, 13])
        imports = {
            entry.dll.decode().lower()
            for table in ("DIRECTORY_ENTRY_IMPORT", "DIRECTORY_ENTRY_DELAY_IMPORT")
            for entry in getattr(pe, table, [])
        }
        require(imports, f"{path}: missing PE imports")
        # A hosted Windows builder already has the Visual Studio runtimes in System32.
        # Check both import tables even when a smoke launch succeeds there.
        for name in imports:
            if re.match(r"(vcruntime|msvcp|concrt|vcomp|msvcr)\d|lib(gcc_s|stdc\+\+|winpthread)", name):
                # Only the intermediate cross-build may defer this DLL to the Windows redist job.
                if runtime is None and name == "vcruntime140.dll":
                    continue
                require(runtime is not None and (runtime / name).is_file(), f"{path}: unbundled runtime {name}")
        print(path.name, "imports", " ".join(sorted(imports)))


def linux(path, arch, musl, shared=False):
    from elftools.elf.elffile import ELFFile

    with path.open("rb") as stream:
        elf = ELFFile(stream)
        machine = {"x64": "EM_X86_64", "arm64": "EM_AARCH64"}[arch]
        require(elf["e_machine"] == machine, f"{path}: wrong architecture")
        interpreter = next((seg.get_interp_name() for seg in elf.iter_segments()
                            if seg["p_type"] == "PT_INTERP"), "")
        if not shared:
            require(("musl" in interpreter or not interpreter) == musl, f"{path}: unexpected {interpreter}")
        section = elf.get_section_by_name(".gnu.version_r")
        versions = [] if not section else [
            tuple(map(int, aux.name[6:].split(".")))
            for _, entries in section.iter_versions() for aux in entries
            if re.fullmatch(r"GLIBC_\d+(\.\d+)+", aux.name)
        ]
        require(musl or versions, f"{path}: no glibc version information")
        # Machine connections load Iroh lazily. Keep its higher floor explicit.
        limit = (2, 34) if path.name.startswith("iroh.") else (2, 31)
        require(max(versions, default=()) <= limit, f"{path}: exceeds glibc {limit}")
        print(path.name, interpreter, "max GLIBC", max(versions, default=None))


def embedded(root, cli, arch, win, musl, runtime):
    # A successful Bun cross-compile can silently omit a dynamic optional import.
    platform = ("win32-" if win else "linux-") + arch
    abi = "-msvc" if win else "-musl" if musl else "-gnu"
    packages = {
        "@opentui/core-" + platform + ("-musl" if musl else ""): "opentui.dll" if win else "libopentui.so",
        "@opencode/pty-" + platform + ("" if win else abi): "bin/opencode-pty.exe" if win else "bin/opencode-pty",
        "@number0/iroh-" + platform + abi: "iroh.*.node",
        "@ff-labs/fff-bin-" + platform + ("" if win else abi): "fff_c.dll" if win else "libfff_c.so",
        "@parcel/watcher-" + platform + ("" if win else "-musl" if musl else "-glibc"): "watcher.node",
    }
    modules = root / "node_modules"
    lock = (root / "bun.lock").read_text(encoding="utf-8")
    with cli.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as binary:
        for package, pattern in packages.items():
            pin = re.search(r'"' + re.escape(package) + r'"\s*:\s*\["[^"]+@([^"]+)"', lock)
            require(pin, f"missing lockfile entry for {package}")
            # Local Bun caches may also contain native modules from previous releases.
            store = package.replace("/", "+") + "@" + pin[1]
            dirs = [modules / package, *(modules / ".bun").glob(store + "*/node_modules/" + package)]
            path = next((
                p for d in dirs if (d / "package.json").is_file()
                and json.loads((d / "package.json").read_text(encoding="utf-8"))["version"] == pin[1]
                for p in d.glob(pattern) if p.is_file() and binary.find(p.read_bytes()) >= 0
            ), None)
            require(path, f"{cli}: missing embedded {package}@{pin[1]}")
            if win:
                windows(path, arch, runtime)
            else:
                linux(path, arch, musl, shared=path.suffix in (".so", ".node"))
        rg = "rg.exe" if win else "rg"
        require(any(binary.find(p.read_bytes()) >= 0 for p in (root / "packages/cli/.cache/ripgrep").rglob(rg)),
                f"{cli}: missing embedded ripgrep")


def verify():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", help="CLI target, e.g. windows-x64-baseline")
    parser.add_argument("cli", type=Path, help="unpacked standalone CLI bin directory")
    parser.add_argument("--desktop", type=Path, help="unpacked Windows folder or Linux tar root")
    parser.add_argument("--embedded", action="store_true", help="compare with installed target binaries on the build host")
    parser.add_argument("--before-redist", action="store_true", help="intermediate cross-build before Windows packaging")
    args = parser.parse_args()
    system, arch, *flags = args.target.split("-")
    require(system in ("windows", "linux") and arch in ("x64", "arm64"), "unsupported target")
    root = Path(__file__).resolve().parents[2]
    version = json.loads((root / "package.json").read_text())["version"]
    win = system == "windows"
    cli = args.cli / ("opencode.exe" if win else "opencode")
    binaries = [cli]
    if args.before_redist:
        require(win and args.embedded and not args.desktop, "only for the intermediate Windows CLI")
    if win and not args.before_redist:
        binaries.append(args.cli / "vcruntime140.dll")
        require((args.cli / "opencode-portable").is_file(), "missing standalone CLI portable marker")
        require((args.cli / "data/README.txt").is_file(), "missing standalone CLI bootstrap directory")
    if args.embedded:
        embedded(root, cli, arch, win, "musl" in flags, None if args.before_redist else cli.parent)
    if args.desktop:
        app = args.desktop
        if win:
            binaries.extend([app / "opencode-desktop.exe", app / "opencode-desktop.dll"])
            require(digest(app / "vcruntime140.dll") == digest(args.cli / "vcruntime140.dll"), "VC runtime mismatch")
            for name in ("notification-icon.png", "LICENSE", "THIRD_PARTY_NOTICES.md"):
                require((app / name).is_file(), f"missing {name}")
            manifest = root / "packages/desktop/crates/opencode-i18n/locales/locales.json"
            for locale in json.loads(manifest.read_text(encoding="utf-8"))["locales"]:
                if locale["id"] != "en":
                    for ext in ("txt", "spans"):
                        path = app / "i18n" / (locale["id"] + "." + ext)
                        require(path.is_file() and (ext == "txt" or path.stat().st_size), f"missing {path}")
            require((app / "opencode-portable").is_file(), "missing portable marker")
            require((app / "data/README.txt").is_file(), "missing portable data directory")
            resources = app
        else:
            binaries.append(app / "bin/opencode")
            resources = app / "share/opencode"
        sidecar = resources / ("opencode-cli.exe" if win else "opencode-cli")
        require((resources / "opencode-cli.version").read_text().strip() == version, "sidecar version mismatch")
        require(digest(sidecar) == digest(cli), "Desktop sidecar differs from the CLI archive")
        if not win:
            require(sidecar.stat().st_mode & 0o111, f"{sidecar} is not executable")
    for path in binaries:
        require(path.is_file() and path.stat().st_size, f"missing {path}")
        if win:
            windows(path, arch, path.parent, version)
        else:
            require(path.stat().st_mode & 0o111, f"{path} is not executable")
            linux(path, arch, "musl" in flags)
        print(digest(path), path.name)


if __name__ == "__main__":
    verify()
