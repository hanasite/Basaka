import ctypes, ctypes.wintypes as wt, sys, os, time, threading, json, msvcrt

kernel32 = ctypes.WinDLL('kernel32', use_last_error=True)

# --- types / prototypes ---
class COORD(ctypes.Structure):
    _fields_ = [('X', wt.SHORT), ('Y', wt.SHORT)]

class STARTUPINFOW(ctypes.Structure):
    _fields_ = [
        ('cb', wt.DWORD), ('lpReserved', wt.LPWSTR), ('lpDesktop', wt.LPWSTR),
        ('lpTitle', wt.LPWSTR), ('dwX', wt.DWORD), ('dwY', wt.DWORD),
        ('dwXSize', wt.DWORD), ('dwYSize', wt.DWORD), ('dwXCountChars', wt.DWORD),
        ('dwYCountChars', wt.DWORD), ('dwFillAttribute', wt.DWORD), ('dwFlags', wt.DWORD),
        ('wShowWindow', wt.WORD), ('cbReserved2', wt.WORD), ('lpReserved2', ctypes.c_void_p),
        ('hStdInput', wt.HANDLE), ('hStdOutput', wt.HANDLE), ('hStdError', wt.HANDLE),
    ]

class STARTUPINFOEXW(ctypes.Structure):
    _fields_ = [('StartupInfo', STARTUPINFOW), ('lpAttributeList', ctypes.c_void_p)]

class PROCESS_INFORMATION(ctypes.Structure):
    _fields_ = [('hProcess', wt.HANDLE), ('hThread', wt.HANDLE), ('dwProcessId', wt.DWORD), ('dwThreadId', wt.DWORD)]

class SECURITY_ATTRIBUTES(ctypes.Structure):
    _fields_ = [('nLength', wt.DWORD), ('lpSecurityDescriptor', ctypes.c_void_p), ('bInheritHandle', wt.BOOL)]

HPCON = ctypes.c_void_p
PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE = 0x00020016
EXTENDED_STARTUPINFO_PRESENT = 0x00080000
CREATE_UNICODE_ENVIRONMENT = 0x00000400

kernel32.CreatePipe.argtypes = [ctypes.POINTER(wt.HANDLE), ctypes.POINTER(wt.HANDLE), ctypes.POINTER(SECURITY_ATTRIBUTES), wt.DWORD]
kernel32.SetHandleInformation.argtypes = [wt.HANDLE, wt.DWORD, wt.DWORD]
kernel32.CloseHandle.argtypes = [wt.HANDLE]
kernel32.CreatePseudoConsole.argtypes = [COORD, wt.HANDLE, wt.HANDLE, wt.DWORD, ctypes.POINTER(HPCON)]
kernel32.CreatePseudoConsole.restype = ctypes.c_long
kernel32.ClosePseudoConsole.argtypes = [HPCON]
kernel32.InitializeProcThreadAttributeList.argtypes = [ctypes.c_void_p, wt.DWORD, wt.DWORD, ctypes.POINTER(ctypes.c_size_t)]
kernel32.UpdateProcThreadAttribute.argtypes = [ctypes.c_void_p, wt.DWORD, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_void_p]
kernel32.DeleteProcThreadAttributeList.argtypes = [ctypes.c_void_p]
kernel32.CreateProcessW.argtypes = [wt.LPCWSTR, wt.LPWSTR, ctypes.c_void_p, ctypes.c_void_p, wt.BOOL, wt.DWORD, ctypes.c_void_p, wt.LPCWSTR, ctypes.POINTER(STARTUPINFOEXW), ctypes.POINTER(PROCESS_INFORMATION)]
kernel32.DeleteProcThreadAttributeList.restype = None
kernel32.ReadFile.argtypes = [wt.HANDLE, ctypes.c_void_p, wt.DWORD, ctypes.POINTER(wt.DWORD), ctypes.c_void_p]
kernel32.WriteFile.argtypes = [wt.HANDLE, ctypes.c_void_p, wt.DWORD, ctypes.POINTER(wt.DWORD), ctypes.c_void_p]
kernel32.TerminateProcess.argtypes = [wt.HANDLE, wt.UINT]
kernel32.WaitForSingleObject.argtypes = [wt.HANDLE, wt.DWORD]
kernel32.GetExitCodeProcess.argtypes = [wt.HANDLE, ctypes.POINTER(wt.DWORD)]
kernel32.ResizePseudoConsole.argtypes = [HPCON, COORD]
kernel32.ResizePseudoConsole.restype = ctypes.c_long


def make_env(overrides, remove_prefixes):
    env = {}
    for k, v in os.environ.items():
        if any(k.startswith(p) for p in remove_prefixes):
            continue
        env[k] = v
    for k, v in overrides.items():
        if v is None:
            env.pop(k, None)
        else:
            env[k] = v
    items = sorted(env.items(), key=lambda kv: kv[0].upper())
    block = ''.join('%s=%s\0' % (k, v) for k, v in items) + '\0'
    return ctypes.create_unicode_buffer(block)


def main():
    import argparse
    ap = argparse.ArgumentParser()
    ap.add_argument('--cwd', required=True)
    ap.add_argument('--out', required=True)  # output prefix: <out>.raw, <out>.events.jsonl
    ap.add_argument('--timeout', type=float, default=60.0)
    ap.add_argument('--cols', type=int, default=120)
    ap.add_argument('--rows', type=int, default=30)
    ap.add_argument('--claude-config-dir', default=None)
    ap.add_argument('--schedule', default='')
    ap.add_argument('--std-null', action='store_true')  # e.g. "4.0:text\\r|8.0:\\u0003"
    ap.add_argument('cmd', nargs=argparse.REMAINDER)
    a = ap.parse_args()
    cmd = a.cmd
    if cmd and cmd[0] == '--':
        cmd = cmd[1:]
    if not cmd:
        print('no cmd'); sys.exit(2)

    overrides = {}
    if a.claude_config_dir:
        overrides['CLAUDE_CONFIG_DIR'] = a.claude_config_dir
    env_block = make_env(overrides, ['CLAUDECODE', 'CLAUDE_CODE_', 'CLAUDE_PID', 'CLAUDE_EFFORT'])

    sa = SECURITY_ATTRIBUTES()
    sa.nLength = ctypes.sizeof(sa)
    sa.bInheritHandle = False
    in_r, in_w = wt.HANDLE(), wt.HANDLE()
    out_r, out_w = wt.HANDLE(), wt.HANDLE()
    if not kernel32.CreatePipe(ctypes.byref(in_r), ctypes.byref(in_w), ctypes.byref(sa), 0):
        raise ctypes.WinError(ctypes.get_last_error())
    if not kernel32.CreatePipe(ctypes.byref(out_r), ctypes.byref(out_w), ctypes.byref(sa), 0):
        raise ctypes.WinError(ctypes.get_last_error())

    hpc = HPCON()
    hr = kernel32.CreatePseudoConsole(COORD(a.cols, a.rows), in_r, out_w, 0, ctypes.byref(hpc))
    if hr != 0:
        raise OSError('CreatePseudoConsole failed hr=%x' % (hr & 0xffffffff))

    size = ctypes.c_size_t(0)
    kernel32.InitializeProcThreadAttributeList(None, 1, 0, ctypes.byref(size))
    attr_buf = ctypes.create_string_buffer(size.value)
    if not kernel32.InitializeProcThreadAttributeList(attr_buf, 1, 0, ctypes.byref(size)):
        raise ctypes.WinError(ctypes.get_last_error())
    if not kernel32.UpdateProcThreadAttribute(attr_buf, 0, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, hpc, ctypes.sizeof(HPCON), None, None):
        raise ctypes.WinError(ctypes.get_last_error())

    si = STARTUPINFOEXW()
    si.StartupInfo.cb = ctypes.sizeof(STARTUPINFOEXW)
    si.lpAttributeList = ctypes.cast(attr_buf, ctypes.c_void_p)
    if a.std_null:
        STARTF_USESTDHANDLES = 0x100
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES
        si.StartupInfo.hStdInput = None
        si.StartupInfo.hStdOutput = None
        si.StartupInfo.hStdError = None
    pi = PROCESS_INFORMATION()
    cmdline = ctypes.create_unicode_buffer(' '.join(cmd))
    ok = kernel32.CreateProcessW(None, cmdline, None, None, False,
                                 EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                                 env_block, a.cwd, ctypes.byref(si), ctypes.byref(pi))
    if not ok:
        err = ctypes.get_last_error()
        kernel32.ClosePseudoConsole(hpc)
        raise ctypes.WinError(err)
    kernel32.CloseHandle(in_r)
    kernel32.CloseHandle(out_w)
    kernel32.DeleteProcThreadAttributeList(attr_buf)

    t0 = time.time()
    events = []
    raw = open(a.out + '.raw', 'wb')
    evf = open(a.out + '.events.jsonl', 'w', encoding='utf-8')
    stop = threading.Event()

    def reader():
        buf = ctypes.create_string_buffer(65536)
        n = wt.DWORD()
        while not stop.is_set():
            ok = kernel32.ReadFile(out_r, buf, 65536, ctypes.byref(n), None)
            if not ok or n.value == 0:
                if not ok and ctypes.get_last_error() == 109:
                    break
                if n.value == 0:
                    break
            data = buf.raw[:n.value]
            if data:
                ts = time.time() - t0
                raw.write(data); raw.flush()
                evf.write(json.dumps({'t': round(ts, 3), 'kind': 'out', 'b64': __import__('base64').b64encode(data).decode()}) + '\n')
                evf.flush()

    rt = threading.Thread(target=reader, daemon=True)
    rt.start()

    sched = []
    if a.schedule:
        for part in a.schedule.split('|'):
            if not part.strip():
                continue
            tsec, data = part.split(':', 1)
            sched.append((float(tsec), data.encode().decode('unicode_escape')))
    sched.sort(key=lambda x: x[0])
    si_idx = 0
    exited = False
    while time.time() - t0 < a.timeout:
        now = time.time() - t0
        while si_idx < len(sched) and now >= sched[si_idx][0]:
            data = sched[si_idx][1].encode('utf-8')
            n = wt.DWORD()
            kernel32.WriteFile(in_w, data, len(data), ctypes.byref(n), None)
            evf.write(json.dumps({'t': round(now, 3), 'kind': 'in', 'text': sched[si_idx][1]}) + '\n')
            evf.flush()
            si_idx += 1
        r = kernel32.WaitForSingleObject(pi.hProcess, 50)
        if r == 0:
            exited = True
            break
    if not exited:
        kernel32.TerminateProcess(pi.hProcess, 137)
    kernel32.WaitForSingleObject(pi.hProcess, 3000)
    code = wt.DWORD()
    kernel32.GetExitCodeProcess(pi.hProcess, ctypes.byref(code))
    time.sleep(0.3)
    stop.set()
    try:
        kernel32.CloseHandle(in_w)
    except Exception:
        pass
    kernel32.ClosePseudoConsole(hpc)
    time.sleep(0.2)
    raw.close(); evf.close()
    print(json.dumps({'pid': pi.dwProcessId, 'exited': exited, 'exit_code': code.value, 'elapsed': round(time.time() - t0, 2)}))

if __name__ == '__main__':
    main()
