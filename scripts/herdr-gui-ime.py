"""Real Windows IME acceptance for an already owned native GUI fixture.

Used only when the normal Windows UI bridge cannot inject input. SendInput uses
physical key scan codes; it never injects Unicode or synthetic WM_IME messages.
"""
import ctypes
from ctypes import wintypes
from pathlib import Path
import time


USER32 = ctypes.WinDLL("user32", use_last_error=True)
KERNEL32 = ctypes.WinDLL("kernel32", use_last_error=True)
IMM32 = ctypes.WinDLL("imm32", use_last_error=True)
USER32.GetForegroundWindow.restype = wintypes.HWND
USER32.GetKeyboardLayout.argtypes = [wintypes.DWORD]
USER32.GetKeyboardLayout.restype = wintypes.HANDLE
USER32.GetKeyboardLayoutList.argtypes = [ctypes.c_int, ctypes.POINTER(wintypes.HANDLE)]
USER32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
USER32.SetForegroundWindow.argtypes = [wintypes.HWND]
USER32.SendMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
KERNEL32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
KERNEL32.OpenProcess.restype = wintypes.HANDLE
KERNEL32.QueryFullProcessImageNameW.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR,
                                             ctypes.POINTER(wintypes.DWORD)]
KERNEL32.CloseHandle.argtypes = [wintypes.HANDLE]
IMM32.ImmGetContext.argtypes = [wintypes.HWND]
IMM32.ImmGetContext.restype = wintypes.HANDLE
IMM32.ImmGetOpenStatus.argtypes = [wintypes.HANDLE]
IMM32.ImmSetOpenStatus.argtypes = [wintypes.HANDLE, wintypes.BOOL]
IMM32.ImmReleaseContext.argtypes = [wintypes.HWND, wintypes.HANDLE]


class KeyboardInput(ctypes.Structure):
    _fields_ = [("vk", wintypes.WORD), ("scan", wintypes.WORD), ("flags", wintypes.DWORD),
                ("time", wintypes.DWORD), ("extra", ctypes.c_size_t)]


class InputData(ctypes.Union):
    _fields_ = [("keyboard", KeyboardInput), ("padding", ctypes.c_ubyte * 32)]


class Input(ctypes.Structure):
    _fields_ = [("kind", wintypes.DWORD), ("data", InputData)]


USER32.SendInput.argtypes = [wintypes.UINT, ctypes.POINTER(Input), ctypes.c_int]


def run(driver):
    hwnd, pid = driver.hwnd, driver.process.pid
    owner = wintypes.DWORD()
    thread = USER32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
    assert owner.value == pid, "IME target PID changed"
    process = KERNEL32.OpenProcess(0x1000, False, pid)
    assert process, "cannot verify IME target executable"
    try:
        path, length = ctypes.create_unicode_buffer(32768), wintypes.DWORD(32768)
        assert KERNEL32.QueryFullProcessImageNameW(process, 0, path, ctypes.byref(length))
        assert Path(path.value).resolve() == driver.app.resolve(), "IME target is not the fixture app"
    finally:
        KERNEL32.CloseHandle(process)
    assert (Path(driver.env["HITTY_CONFIG_DIR"]) / "terminal-startup-fixture").is_file()

    foreground = USER32.GetForegroundWindow()
    original_layout = USER32.GetKeyboardLayout(thread)
    cursor = wintypes.POINT()
    USER32.GetCursorPos(ctypes.byref(cursor))
    layouts = (wintypes.HANDLE * USER32.GetKeyboardLayoutList(0, None))()
    USER32.GetKeyboardLayoutList(len(layouts), layouts)
    chinese = next((layout for layout in layouts if layout & 0xFFFF == 0x0804), None)
    assert chinese, "no installed Simplified Chinese keyboard layout"
    context = None
    original_open = None
    toggled_shift = False
    samples = []

    def focus_is_owned():
        current = wintypes.DWORD()
        USER32.GetWindowThreadProcessId(hwnd, ctypes.byref(current))
        assert current.value == pid and driver.process.poll() is None
        assert USER32.GetForegroundWindow() == hwnd, "IME fixture lost foreground; input stopped"

    def keys(*virtual_keys):
        focus_is_owned()
        events = []
        for vk in virtual_keys:
            scan = USER32.MapVirtualKeyW(vk, 0)
            events.append(Input(1, InputData(keyboard=KeyboardInput(0, scan, 0x0008, 0, 0))))
        for vk in reversed(virtual_keys):
            scan = USER32.MapVirtualKeyW(vk, 0)
            events.append(Input(1, InputData(keyboard=KeyboardInput(0, scan, 0x0008 | 0x0002, 0, 0))))
        batch = (Input * len(events))(*events)
        sent = USER32.SendInput(len(events), batch, ctypes.sizeof(Input))
        assert sent == len(events), f"SendInput sent {sent}/{len(events)}"
        time.sleep(0.06)

    def compose():
        for letter in "zhongwen":
            keys(ord(letter.upper()))
            driver.request("snapshot")
            samples.append({"physical_key": letter, "marked_text": driver.pane()["marked_text"]})

    try:
        USER32.SetForegroundWindow(hwnd)
        focus_is_owned()
        USER32.SetCursorPos(0, 0)
        USER32.SendMessageW(hwnd, 0x0050, 0, chinese)  # Select an installed layout, not IME text.
        assert USER32.GetKeyboardLayout(thread) & 0xFFFF == 0x0804
        context = IMM32.ImmGetContext(hwnd)
        if context:
            original_open = bool(IMM32.ImmGetOpenStatus(context))
            IMM32.ImmSetOpenStatus(context, True)
        driver.request("text", "echo GUI_IME_")
        compose()
        if not driver.pane()["marked_text"]:
            # Modern Pinyin's English mode is separate from IMM open status.
            # Clear only this fixture draft, then toggle it with the real key.
            keys(0x1B)
            driver.request("key", "ctrl-c")
            driver.wait(lambda: driver.pane()["at_prompt"], "IME retry prompt")
            driver.request("text", "echo GUI_IME_")
            keys(0x10)
            toggled_shift = True
            compose()
        assert driver.pane()["marked_text"], "physical Pinyin keys produced no composition"
        composing = driver.checkpoint("ime-01-composing")
        assert composing["gui"]["panes"][0]["marked_text"]
        keys(0x20)  # Confirm the first real IME candidate.
        driver.request("snapshot")
        assert not driver.pane()["marked_text"], "IME candidate did not commit"
        driver.request("text", "_73196")
        driver.checkpoint("ime-02-committed")
        before = driver.pane()["prompt_seq"]
        keys(0x0D)
        driver.wait(lambda: driver.pane()["at_prompt"] and driver.pane()["prompt_seq"] > before
                    and "GUI_IME_中文_73196" in [line.strip() for line in driver.pane()["screen"].splitlines()],
                    "real IME command output")
        driver.checkpoint("ime-03-output")
        return {"status": "passed", "method": "Windows SendInput physical scan codes",
                "installed_layout": hex(chinese), "original_layout": hex(original_layout),
                "keys": "zhongwen, Space (candidate confirmation), Enter (submit)",
                "composition_samples": samples, "output": "GUI_IME_中文_73196",
                "fallback_reason": "normal native UI bridge unavailable (os error 2 / Transport closed)"}
    finally:
        if USER32.GetForegroundWindow() == hwnd and toggled_shift:
            keys(0x10)
        if context:
            if original_open is not None:
                IMM32.ImmSetOpenStatus(context, original_open)
            IMM32.ImmReleaseContext(hwnd, context)
        USER32.SendMessageW(hwnd, 0x0050, 0, original_layout)
        USER32.SetCursorPos(cursor.x, cursor.y)
        if foreground and USER32.IsWindow(foreground):
            USER32.SetForegroundWindow(foreground)
