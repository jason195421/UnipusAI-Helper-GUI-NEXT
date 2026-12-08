# -*- mode: python ; coding: utf-8 -*-
"""PyInstaller spec for UnipusAI-Helper.

One Windows spec produces two build variants, selected by UNIPUS_BUILD_MODE:

  debug    console=True; terminal visible; name suffix "-Debug".
  release  console=False; pure GUI / windowed, no terminal.

The runtime (UnipusAI_Helper.py) detects a windowed build automatically
(sys.stdout/stderr/stdin are None) and switches to GUI_MODE: stdio is
redirected to log files, fatal errors surface as a system dialog, and the
interactive environment-check menu is skipped.  A release build additionally
forces UNIPUS_GUI=1 through a runtime hook, so the console flag remains the
single source of truth for debug vs release behaviour.
"""
from PyInstaller.utils.hooks import collect_data_files, collect_submodules
import os
import shutil
import sys as _sys

if _sys.platform != 'win32':
    raise RuntimeError('WinUI 3 desktop builds require Windows')

APP_VERSION = "3.9.19"

BUILD_MODE = os.environ.get("UNIPUS_BUILD_MODE", "release").strip().lower()
if BUILD_MODE not in ("debug", "release"):
    BUILD_MODE = "release"
IS_DEBUG = BUILD_MODE == "debug"
USE_UPX = _sys.platform == "win32" and os.environ.get("UNIPUS_ENABLE_UPX") == "1" and bool(shutil.which("upx"))
SUFFIX = "-Debug" if IS_DEBUG else ""

CONSOLE = IS_DEBUG

EXE_NAME = "UnipusAI-Helper" + SUFFIX
COLLECT_NAME = "UnipusAI-Helper" + SUFFIX
RUNTIME_HOOKS = [] if IS_DEBUG else ["scripts/gui_runtime_hook.py"]

print("[spec] BUILD_MODE=%s IS_DEBUG=%s CONSOLE=%s EXE_NAME=%s USE_UPX=%s" % (
          BUILD_MODE, IS_DEBUG, CONSOLE, EXE_NAME, USE_UPX))


def _ffmpeg_platform_id():
    """返回本次构建要内置的 ffmpeg/<id> 目录（与 ffmpeg_runtime.platform_id 一致）。"""
    return "win32-x64"


_native_publish = os.path.join('winui', 'publish')
if not os.path.isfile(os.path.join(_native_publish, 'UnipusAI.Helper.exe')):
    raise RuntimeError('WinUI executable missing; run dotnet publish before PyInstaller')
datas = [(_native_publish, 'winui')]
datas += collect_data_files('whisper')
datas += collect_data_files('selenium')

# 内置 FFmpeg：把对应平台的 ffmpeg/ffprobe 二进制原样收进 _MEIPASS，
# 运行时由 unipus_helper.ffmpeg_runtime 注入 PATH，首次启动无需联网下载。
# 该目录由 scripts/fetch_ffmpeg.py 或 GitHub Actions 在构建前生成（不进 git）。
_ffmpeg_id = _ffmpeg_platform_id()
_ffmpeg_dir = os.path.join('ffmpeg', _ffmpeg_id)
if os.path.isdir(_ffmpeg_dir):
    datas.append((_ffmpeg_dir, 'ffmpeg/' + _ffmpeg_id))
else:
    print('[spec] WARNING: 未找到 ' + _ffmpeg_dir + '，请先运行 scripts/fetch_ffmpeg.py --platform ' + _ffmpeg_id)

# 内置 Whisper 模型权重：whisper_models/base.pt 由 scripts/fetch_whisper.py
# 在构建前准备（复用本机 whisper 缓存或从官方镜像下载），随 _MEIPASS 发布。
# 运行时 unipus_helper.whisper_runtime 定位该目录并作为 download_root 传给
# whisper.load_model，文件 SHA256 与官方 URL 内嵌校验值一致，首次识别零联网。
_whisper_models_dir = 'whisper_models'
if os.path.isfile(os.path.join(_whisper_models_dir, 'base.pt')):
    datas.append((_whisper_models_dir, _whisper_models_dir))
else:
    print('[spec] WARNING: 未找到 whisper_models/base.pt，请先运行 scripts/fetch_whisper.py')

hiddenimports = collect_submodules('unipus_helper')
# selenium 4.x 在 selenium/webdriver/__init__.py 用 __getattr__ + importlib.import_module
# 懒加载 webdriver.EdgeOptions / Edge / ActionChains / Keys 等（第 92-103 行），
# PyInstaller 静态分析发现不了这些动态导入，必须显式收集全部子模块，
# 否则运行时报 ModuleNotFoundError: No module named 'selenium.webdriver.edge.options'。
hiddenimports += collect_submodules('selenium')
hiddenimports += ['edge_tts', 'tiktoken_ext.openai_public', 'whisper']
hiddenimports += ['winreg', 'winsound']

a = Analysis(
    ['UnipusAI_Helper.py'],
    pathex=[],
    binaries=[],
    datas=datas,
    hiddenimports=hiddenimports,
    hookspath=[],
    hooksconfig={},
    runtime_hooks=RUNTIME_HOOKS,
    excludes=['PyQt5', 'PyQt6', 'PySide2', 'PySide6', 'qfluentwidgets'],
    noarchive=False,
    optimize=0,
)
pyz = PYZ(a.pure)

exe = EXE(
    pyz,
    a.scripts,
    [],
    exclude_binaries=True,
    name=EXE_NAME,
    debug=False,
    bootloader_ignore_signals=False,
    strip=False,
    upx=USE_UPX,
    console=CONSOLE,
    disable_windowed_traceback=False,
    argv_emulation=False,
    target_arch=None,
    codesign_identity=None,
    entitlements_file=None,
)
coll = COLLECT(
    exe,
    a.binaries,
    a.datas,
    strip=False,
    upx=USE_UPX,
    upx_exclude=["*.pyd"],
    name=COLLECT_NAME,
)
