"""Which escapes of a program does a pseudoconsole pass? argv: nothing for the one of Windows, or a conpty.dll."""
import ctypes, os, subprocess, sys, threading, time
from ctypes import wintypes

CHILD = r'''
import ctypes, os, time
k = ctypes.windll.kernel32
out = k.GetStdHandle(-11)
mode = ctypes.c_uint32()
k.GetConsoleMode(out, ctypes.byref(mode))
k.SetConsoleMode(out, mode.value | 1 | 4)
os.write(1, b"BEFORE\x1b_Ga=T,q=2,i=7,f=24,s=1,v=1;AAAA\x1b\\MIDDLE\x1b]52;c;aGk=\x07AFTER\r\n")
time.sleep(1)
'''

class COORD(ctypes.Structure):
    _fields_ = [("X", ctypes.c_short), ("Y", ctypes.c_short)]

class STARTUPINFOEX(ctypes.Structure):
    _fields_ = [("cb", wintypes.DWORD), ("r1", wintypes.LPWSTR), ("desk", wintypes.LPWSTR), ("title", wintypes.LPWSTR),
                ("n", wintypes.DWORD * 7), ("flags", wintypes.DWORD), ("show", wintypes.WORD), ("cb2", wintypes.WORD),
                ("r2", ctypes.c_void_p), ("i", wintypes.HANDLE), ("o", wintypes.HANDLE), ("e", wintypes.HANDLE),
                ("attrs", ctypes.c_void_p)]

class PI(ctypes.Structure):
    _fields_ = [("p", wintypes.HANDLE), ("t", wintypes.HANDLE), ("pid", wintypes.DWORD), ("tid", wintypes.DWORD)]

k = ctypes.WinDLL("kernel32", use_last_error=True)
dll = ctypes.WinDLL(os.path.abspath(sys.argv[1])) if len(sys.argv) > 1 else k
def export(name):
    for spelled in (name, "Conpty" + name):
        try:
            return getattr(dll, spelled)
        except AttributeError:
            pass
    raise SystemExit(f"no {name} in {dll}")
create, close = export("CreatePseudoConsole"), export("ClosePseudoConsole")
create.argtypes = [COORD, wintypes.HANDLE, wintypes.HANDLE, wintypes.DWORD, ctypes.POINTER(ctypes.c_void_p)]
create.restype = ctypes.c_long
close.argtypes, close.restype = [ctypes.c_void_p], None
k.InitializeProcThreadAttributeList.argtypes = [ctypes.c_void_p, wintypes.DWORD, wintypes.DWORD, ctypes.POINTER(ctypes.c_size_t)]
k.UpdateProcThreadAttribute.argtypes = [ctypes.c_void_p, wintypes.DWORD, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_void_p]
k.CreatePipe.argtypes = [ctypes.POINTER(wintypes.HANDLE), ctypes.POINTER(wintypes.HANDLE), ctypes.c_void_p, wintypes.DWORD]
k.ReadFile.argtypes = [wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(wintypes.DWORD), ctypes.c_void_p]
k.WriteFile.argtypes = [wintypes.HANDLE, ctypes.c_char_p, wintypes.DWORD, ctypes.POINTER(wintypes.DWORD), ctypes.c_void_p]
k.CreateProcessW.argtypes = [wintypes.LPCWSTR, wintypes.LPWSTR, ctypes.c_void_p, ctypes.c_void_p, wintypes.BOOL, wintypes.DWORD, ctypes.c_void_p, wintypes.LPCWSTR, ctypes.c_void_p, ctypes.c_void_p]
k.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]

def pipe():
    r, w = wintypes.HANDLE(), wintypes.HANDLE()
    assert k.CreatePipe(ctypes.byref(r), ctypes.byref(w), None, 0)
    return r, w
in_r, in_w = pipe(); out_r, out_w = pipe()
pc = ctypes.c_void_p()
hr = create(COORD(80, 24), in_r, out_w, 0, ctypes.byref(pc))
assert hr == 0, hex(hr & 0xffffffff)
data = bytearray()
def read():
    buf, n = ctypes.create_string_buffer(4096), wintypes.DWORD()
    while k.ReadFile(out_r, buf, 4096, ctypes.byref(n), None) and n.value:
        data.extend(buf.raw[:n.value])
        # a new pseudoconsole asks for the attributes and the cursor and waits for the answers
        for question, answer in ((b"\x1b[6n", b"\x1b[1;1R"), (b"\x1b[c", b"\x1b[?61c")):
            if question in buf.raw[:n.value]:
                k.WriteFile(in_w, answer, len(answer), ctypes.byref(wintypes.DWORD()), None)
threading.Thread(target=read, daemon=True).start()
size = ctypes.c_size_t()
k.InitializeProcThreadAttributeList(None, 1, 0, ctypes.byref(size))
attrs = ctypes.create_string_buffer(size.value)
assert k.InitializeProcThreadAttributeList(attrs, 1, 0, ctypes.byref(size))
assert k.UpdateProcThreadAttribute(attrs, 0, 0x20016, pc, ctypes.sizeof(ctypes.c_void_p), None, None)
si = STARTUPINFOEX(); si.cb = ctypes.sizeof(si); si.flags = 0x100; si.attrs = ctypes.cast(attrs, ctypes.c_void_p).value
pi = PI()
line = ctypes.create_unicode_buffer(subprocess.list2cmdline([sys.executable, "-I", "-c", CHILD]))
assert k.CreateProcessW(None, line, None, None, False, 0x80000, None, None, ctypes.byref(si), ctypes.byref(pi)), ctypes.get_last_error()
k.WaitForSingleObject(pi.p, 15000)
time.sleep(1)
print("pseudoconsole:", sys.argv[1:] or "of Windows", sys.getwindowsversion().build, "(%s)" % sys.version.split()[0])
print("output:", bytes(data))
print("RESULT text:", b"AFTER" in data, "| APC G passed:", b"\x1b_Ga=T" in data, "| OSC 52 passed:", b"\x1b]52;" in data, flush=True)
os._exit(0)
