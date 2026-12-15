#pragma once
// Linux ABI for the Win32 types used by the Kerosene and ViceHook SDKs.
// Declarations based on ACDevkit Kerosene tests/sim/shim/windows.h, MIT.
#include <cstdint>
#include <cstring>
#include <cwchar>
#include <cstdio>
#include <string>
#include <map>
#include <sys/stat.h>
#include <unistd.h>
#define __declspec(x)
#define APIENTRY
#define WINAPI
typedef void *HMODULE;
typedef void *HWND;
typedef void *LPVOID;
typedef void *FARPROC;
typedef uint32_t DWORD;
typedef uint16_t WORD;
typedef uint8_t BYTE;
typedef int BOOL;
typedef short SHORT;
typedef int32_t LONG;
typedef struct {
    long left, top, right, bottom;
} RECT;
typedef union {
    struct {
        uint32_t LowPart;
        int32_t HighPart;
    };
    long long QuadPart;
} LARGE_INTEGER;
#define TRUE 1
#define FALSE 0
#define MAX_PATH 4096
#define CP_UTF8 65001
#define ERROR_SUCCESS 0
#define INVALID_FILE_ATTRIBUTES ((DWORD) - 1)
#define FILE_ATTRIBUTE_DIRECTORY 0x10
#define MOVEFILE_REPLACE_EXISTING 1
#define DLL_PROCESS_ATTACH 1
#define DLL_PROCESS_DETACH 0
// Host-specific extensions to the ViceHook blockGameInput mask.
#define PV_BLOCK_PAD_MOVEMENT 4
#define PV_BLOCK_PAD_LOOK 8
#define VK_LBUTTON 1
#define VK_RBUTTON 2
#define VK_CAPITAL 0x14
#define VK_OEM_5 0xDC
#define VK_BACK 0x08
#define VK_RETURN 0x0D
#define VK_SHIFT 0x10
#define VK_CONTROL 0x11
#define VK_MENU 0x12
#define VK_ESCAPE 0x1B
#define VK_SPACE 0x20
#define VK_LEFT 0x25
#define VK_UP 0x26
#define VK_RIGHT 0x27
#define VK_DOWN 0x28
#define VK_NUMPAD0 0x60
#define VK_NUMPAD2 0x62
#define VK_NUMPAD4 0x64
#define VK_NUMPAD5 0x65
#define VK_NUMPAD6 0x66
#define VK_NUMPAD8 0x68
#define VK_NUMPAD9 0x69
#define VK_SUBTRACT 0x6D
#define VK_DECIMAL 0x6E
#define VK_F7 0x76
#define VK_F8 0x77
#define VK_F9 0x78
#define VK_LSHIFT 0xA0
#define VK_RSHIFT 0xA1
#define VK_OEM_COMMA 0xBC
#define VK_OEM_MINUS 0xBD
#define VK_OEM_PERIOD 0xBE
// Key Bindings (0.11.0): Ctrl / Alt / Shift each side, Tab, Insert (ViceHook's reload), ` (its console), numpad 1
// 3 7.
#ifndef VK_TAB
#define VK_TAB 0x09
#endif
#ifndef VK_INSERT
#define VK_INSERT 0x2D
#endif
#ifndef VK_OEM_3
#define VK_OEM_3 0xC0
#endif
#ifndef VK_LCONTROL
#define VK_LCONTROL 0xA2
#define VK_RCONTROL 0xA3
#define VK_LMENU 0xA4
#define VK_RMENU 0xA5
#endif
#ifndef VK_NUMPAD1
#define VK_NUMPAD1 0x61
#define VK_NUMPAD3 0x63
#define VK_NUMPAD7 0x67
#endif
// Hotkey keys (ui.cpp) and a case-blind wide compare.
#define VK_F1 0x70
#define VK_F2 0x71
#define VK_F3 0x72
#define VK_F4 0x73
#define VK_F5 0x74
#define VK_F6 0x75
#define VK_F10 0x79
#define VK_F11 0x7A
#define VK_F12 0x7B
#define VK_HOME 0x24
#define VK_END 0x23
#define VK_PRIOR 0x21
#define VK_NEXT 0x22
#define VK_DELETE 0x2E
#define VK_MULTIPLY 0x6A
#define VK_ADD 0x6B
#define VK_DIVIDE 0x6F
#define VK_SCROLL 0x91
#define VK_PAUSE 0x13
// Punctuation keys (hotkeys, 0.11.0)
#define VK_OEM_1 0xBA
#define VK_OEM_PLUS 0xBB
#define VK_OEM_2 0xBF
#define VK_OEM_4 0xDB
#define VK_OEM_6 0xDD
#define VK_OEM_7 0xDE
#include <cwctype>
inline int _wcsnicmp(const wchar_t *a, const wchar_t *b, size_t n) {
    for (size_t i = 0; i < n; ++i) {
        const wint_t x = towlower(a[i]), y = towlower(b[i]);
        if (x != y)
            return x < y ? -1 : 1;
        if (!x)
            return 0;
    }
    return 0;
}

struct FILETIME {
    DWORD dwLowDateTime = 0, dwHighDateTime = 0;
};
struct WIN32_FILE_ATTRIBUTE_DATA {
    DWORD dwFileAttributes;
    FILETIME ftCreationTime, ftLastAccessTime, ftLastWriteTime;
    DWORD nFileSizeHigh, nFileSizeLow;
};
enum GET_FILEEX_INFO_LEVELS { GetFileExInfoStandard };
typedef void *HANDLE;
#define INVALID_HANDLE_VALUE ((HANDLE)(intptr_t)-1)
struct WIN32_FIND_DATAW {
    DWORD dwFileAttributes;
    wchar_t cFileName[260];
};
typedef struct {
    void *BaseAddress;
    void *AllocationBase;
    DWORD AllocationProtect;
    size_t RegionSize;
    DWORD State, Protect, Type;
} MEMORY_BASIC_INFORMATION;
#define MEM_COMMIT 0x1000
#define PAGE_NOACCESS 0x01
#define PAGE_READWRITE 0x04
#define PAGE_GUARD 0x100
#define __fastcall __attribute__((ms_abi))
#define CALLBACK
#define __cdecl
#define PAGE_READONLY 0x02
#define PAGE_EXECUTE 0x10
#define PAGE_EXECUTE_READ 0x20
#define PAGE_EXECUTE_READWRITE 0x40
#define MEM_FREE 0x10000
#define MEM_PRIVATE 0x20000
#define MEM_MAPPED 0x40000
#define MEM_RESERVE 0x2000
#define GW_OWNER 4
#define GWL_STYLE (-16)
#define MONITOR_DEFAULTTONEAREST 2
#define _strtoui64 strtoull
using LPARAM = intptr_t;
using HMONITOR = void *;
using DWORD64 = uint64_t;
using WNDENUMPROC = BOOL (*)(HWND, LPARAM);
struct MONITORINFO {
    DWORD cbSize;
    RECT rcMonitor, rcWork;
    DWORD dwFlags;
};
struct SYSTEM_INFO {
    DWORD dwAllocationGranularity = 65536;
};
struct RUNTIME_FUNCTION {
    DWORD BeginAddress, EndAddress, UnwindData;
};
BOOL QueryPerformanceFrequency(LARGE_INTEGER *);
BOOL QueryPerformanceCounter(LARGE_INTEGER *);
HWND GetForegroundWindow();
DWORD GetCurrentProcessId();
DWORD GetWindowThreadProcessId(HWND, DWORD *);
BOOL GetClientRect(HWND, RECT *);
BOOL EnumWindows(WNDENUMPROC, LPARAM);
int GetClassNameW(HWND, wchar_t *, int);
BOOL IsWindowVisible(HWND);
BOOL IsWindow(HWND);
BOOL GetWindowRect(HWND, RECT *);
HMONITOR MonitorFromWindow(HWND, DWORD);
BOOL GetMonitorInfoW(HMONITOR, MONITORINFO *);
HWND GetWindow(HWND, unsigned);
LONG GetWindowLongW(HWND, int);
DWORD GetModuleFileNameW(HMODULE, wchar_t *, DWORD);
DWORD GetFileAttributesW(const wchar_t *);
BOOL CreateDirectoryW(const wchar_t *, void *);
FILE *_wfopen(const wchar_t *, const wchar_t *);
BOOL MoveFileExW(const wchar_t *, const wchar_t *, DWORD);
BOOL MoveFileW(const wchar_t *, const wchar_t *);
BOOL DeleteFileW(const wchar_t *);
int WideCharToMultiByte(unsigned, DWORD, const wchar_t *, int, char *, int, const char *, BOOL *);
int MultiByteToWideChar(unsigned, DWORD, const char *, int, wchar_t *, int);
DWORD GetTickCount();
inline BOOL DisableThreadLibraryCalls(HMODULE) {
    return 1;
}
HMODULE GetModuleHandleW(const wchar_t *);
inline HMODULE LoadLibraryW(const wchar_t *) {
    return nullptr;
}
FARPROC GetProcAddress(HMODULE, const char *);
size_t VirtualQuery(const void *, MEMORY_BASIC_INFORMATION *, size_t);
BOOL GetFileAttributesExW(const wchar_t *, GET_FILEEX_INFO_LEVELS, void *);
inline void *GetCurrentProcess() {
    return (void *)-1;
}
BOOL GetProcessTimes(void *, FILETIME *, FILETIME *, FILETIME *, FILETIME *);
LONG CompareFileTime(const FILETIME *, const FILETIME *);
HANDLE FindFirstFileW(const wchar_t *, WIN32_FIND_DATAW *);
BOOL FindNextFileW(HANDLE, WIN32_FIND_DATAW *);
BOOL FindClose(HANDLE);
inline void Sleep(unsigned ms) {
    usleep(ms * 1000);
}
inline LONG InterlockedCompareExchange(volatile LONG *p, LONG put, LONG want) {
    return __sync_val_compare_and_swap(p, want, put);
}
inline void *InterlockedExchangePointer(void *volatile *p, void *x) {
    return __atomic_exchange_n(p, x, __ATOMIC_SEQ_CST);
}
inline void GetSystemInfo(SYSTEM_INFO *s) {
    s->dwAllocationGranularity = 65536;
}
void *VirtualAlloc(void *, size_t, DWORD, DWORD);
BOOL VirtualProtect(void *, size_t, DWORD, DWORD *);
inline void FlushInstructionCache(void *, void *p, size_t n) {
    __builtin___clear_cache((char *)p, (char *)p + n);
}
#include <setjmp.h>
struct PvGuard {
    sigjmp_buf state;
    PvGuard *previous;
    volatile bool armed = false;
    PvGuard() noexcept;
    ~PvGuard() noexcept;
};
#define PV_TRY if (PvGuard pvGuard; sigsetjmp(pvGuard.state, 0) == 0 && (pvGuard.armed = true))
#define PV_EXCEPT(...) else
extern "C" {
uint64_t pv_tls_block();
uint64_t pv_script_program();
uint32_t pv_task_token(uint64_t type, uint32_t (*probe)(uint64_t, uint64_t));
int pv_last_fault(uintptr_t *, uintptr_t *);
void pv_capture_key(int);
int pv_pad_family();
void pv_capture_mouse(int on);
int pv_mouse_down(int vk);
int pv_take_wheel();
void pv_input_event(int, int);
void pv_snapshot(const char *);
const char *pv_directory();
void pv_enumerate(void (*callback)(HMODULE, const char *));
int pv_startup();
void *pv_near_code(uintptr_t, const uint8_t *, size_t);
int pv_capture_status();
void pv_capture_mode(int);
int pv_uppercase(const char *, const char *, char *, size_t);
int pv_check_update(char *, size_t, char *, size_t);
}
extern "C" void *pv_persistent(const char *, void *);
#define PAGE_WRITECOPY 0x08
#define PAGE_EXECUTE_WRITECOPY 0x80
uint64_t GetTickCount64();
