"""Build a self-contained x64 Windows Preview. Never stages the Stable updater."""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import zipfile

ROOT = Path(__file__).resolve().parents[1]
PREFIX = "Hitty-Preview"
BUILD = ROOT / "target/release"


def runtime():
    source = (ROOT / "crates/hitty-core/src/daemon/hc_runtime.rs").read_text(encoding="utf8")
    version = re.search(r'INSTALL_VERSION: &str = "([\d.]+)"', source)[1]
    asset = "herdr-core-windows-x86_64.zip"
    expected = re.search(r'"' + re.escape(asset) + r'",\s*"([0-9a-f]{64})"', source)[1]
    cache = ROOT / "target" / f"hc-{version}.zip"
    if not cache.exists():
        data = subprocess.check_output(["curl.exe", "-fsSL", "--retry", "3",
                                        f"https://releases.herdr.dev/core/{version}/{asset}"])
    else:
        data = cache.read_bytes()
    if hashlib.sha256(data).hexdigest() != expected:
        raise ValueError(f"Invalid {asset} checksum")
    if not cache.exists():
        cache.write_bytes(data)
    return version, data


def main():
    parser = argparse.ArgumentParser(description="Build a Windows x64 portable Preview ZIP.")
    parser.add_argument("--preview", required=True, help="Preview number, e.g. 01 or 01.1")
    preview = parser.parse_args().preview
    if not re.fullmatch(r"[0-9]{2,}(?:[.][0-9]+)?", preview):
        parser.error("expected a Preview number such as 01 or 01.1")
    number, dot, patch = preview.partition(".")
    build = f"hc{number.zfill(3)}{dot}{patch}"
    os.chdir(ROOT)
    rev = subprocess.check_output(["git", "rev-parse", "--short=10", "HEAD"], text=True).strip()
    if subprocess.check_output(["git", "status", "--porcelain"]):
        rev += "-local"
    env = os.environ | {"HITTY_PREVIEW_LABEL": f"Hitty Preview {preview} | {rev}",
                        "CARGO_PROFILE_RELEASE_LTO": "false",
                        "CARGO_PROFILE_RELEASE_CODEGEN_UNITS": "32",
                        "CARGO_PROFILE_RELEASE_OPT_LEVEL": "1"}
    subprocess.run(["cargo", "build", "--release", "--locked", "--features", "portable-preview",
                    "-j", str(min(12, os.cpu_count() or 2))], check=True, env=env)
    version, data = runtime()
    path = ROOT / "target" / f"{PREFIX}-{build}-{rev}-windows-x64.zip"
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED, compresslevel=5) as out:
        out.write(BUILD / "Hitty-Preview.exe", f"{PREFIX}/Hitty-Preview.exe")
        for exe in ["hitty-app.exe", "hitty.exe", "hitty-server.exe"]:
            out.write(BUILD / exe, f"{PREFIX}/app/{exe}")
        for name in ["conpty.dll", "OpenConsole.exe"]:
            out.write(ROOT / "assets/windows/conpty/x64" / name, f"{PREFIX}/app/{name}")
        for item in sorted((ROOT / "assets/completions").glob("*.json")):
            out.write(item, f"{PREFIX}/app/completions/{item.name}")
        for item in ["LICENSE", "NOTICE", "assets/windows/conpty/LICENSE.txt", "assets/fonts/hack/LICENSE.md"]:
            out.write(ROOT / item, f"{PREFIX}/licenses/{item}")
        with zipfile.ZipFile(io.BytesIO(data)) as hc:
            for name in hc.namelist():
                if not name.endswith("/"):
                    out.writestr(f"{PREFIX}/runtimes/herdr-core/{version}/{name}", hc.read(name))
        out.writestr(f"{PREFIX}/build.json", json.dumps(dict(channel="Preview", build=build,
            revision=rev, core=version, core_archive_sha256=hashlib.sha256(data).hexdigest()), indent=2))
        out.writestr(f"{PREFIX}/README.txt", f"""Hitty Preview {preview}  |  Windows x64  |  {rev}  |  herdr-core {version}

完整解压到可写的本地文件夹，再双击 Hitty-Preview.exe。不要在 ZIP 内运行。
窗口标题带有 Hitty Preview。配置、会话和运行时数据位于本目录的 data 下。
请使用新的解压目录，不要复制正在使用的 data。请勿在运行时移动目录。
默认使用内置 herdr-core。在设置的终端引擎中可切换到 Native，新窗格生效。
在本目录的 PowerShell 执行 .\\app\\hitty.exe pane ls --all --json 查看实际引擎。
本版关闭正式更新、全局 CLI 安装和全局 Agent Hook 修改。请自行准备 Shell 和 Agent。
这不是沙箱，命令仍可修改个人文件和 Git 仓库，请先用测试目录。
关闭窗口后终端可能继续运行。彻底退出前请保存工作，再从托盘退出。
连接中断时，请等原终端重新连接。失败的输入不会自动重发，请先检查执行结果。
Core 服务退出会结束原 Shell。保存重要内容后再退出或升级，重开时请新建终端。

升级与回退
1. 退出旧版，保留旧文件夹，把新版完整解压到另一个可写目录。
2. 可选：首次启动前将旧版 data/config/config.json 复制到新版相同位置。
   请勿复制运行中的 data、状态文件或单独替换 herdr-core.exe。
3. 如需回退，先从托盘退出新版，再打开原文件夹中的 Hitty-Preview.exe。
""".encode("utf-8-sig"))
    with zipfile.ZipFile(path) as bundle:
        if bundle.testzip() is not None:
            raise ValueError("Corrupt Preview ZIP")
        manifest = bundle.read(f"{PREFIX}/build.json")
        with zipfile.ZipFile(io.BytesIO(data)) as hc:
            for name in hc.namelist():
                packaged = f"{PREFIX}/runtimes/herdr-core/{version}/{name}"
                if not name.endswith("/") and bundle.read(packaged) != hc.read(name):
                    raise ValueError(f"Packaged runtime mismatch: {name}")
    path.with_suffix(".json").write_bytes(manifest)
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    path.with_suffix(".zip.sha256").write_text(f"{digest}  {path.name}\n", encoding="ascii")
    if output := os.environ.get("GITHUB_OUTPUT"):
        with open(output, "a", encoding="utf-8") as stream:
            print(f"artifact={path.stem}", file=stream)
    print(path, digest)


if __name__ == "__main__":
    main()
