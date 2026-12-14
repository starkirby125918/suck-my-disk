/* The NSIS host has 1024-character strings. Keep PATH entirely in native
   UTF-16 buffers, including the optimistic concurrency check before writing.
   This DLL is loaded from the installer's private temporary directory only. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <wchar.h>

#pragma comment(linker, "/EXPORT:PlanPath=_PlanPath@12")
#pragma comment(linker, "/EXPORT:ApplyPath=_ApplyPath@4")

/* The upper bound includes the terminator. A missing value has type zero. */
#define CAPACITY 32767
typedef struct {
    DWORD type, bytes;
    WCHAR text[CAPACITY];
} Value;

static Value before, after, current;
static WCHAR segment[CAPACITY], expanded[CAPACITY];
static int planned;

/* Saved inside the hashed installation inventory. */
enum { EXISTING, APPENDED, CREATED, EMPTY, TRAILING_SEPARATOR };

static BOOL read_path(Value *value) {
    HKEY key;
    LSTATUS rc = RegOpenKeyExW(HKEY_CURRENT_USER, L"Environment", 0, KEY_QUERY_VALUE, &key);
    if (rc == ERROR_SUCCESS) {
        value->bytes = sizeof(value->text);
        rc = RegQueryValueExW(key, L"Path", NULL, &value->type,
                              (BYTE *)value->text, &value->bytes);
        RegCloseKey(key);
    }
    if (rc == ERROR_FILE_NOT_FOUND) {
        value->type = value->bytes = 0;
        value->text[0] = 0;
        return TRUE;
    }
    if (rc != ERROR_SUCCESS || (value->type != REG_SZ && value->type != REG_EXPAND_SZ)
        || value->bytes < 2 || value->bytes % 2 != 0
        || value->text[value->bytes / 2 - 1] != 0
        || (wcslen(value->text) + 1) * 2 != value->bytes) {
        return FALSE;
    }
    return WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, value->text, -1,
                               NULL, 0, NULL, NULL) > 0;
}

static BOOL equal_value(const Value *a, const Value *b) {
    return a->type == b->type && a->bytes == b->bytes
        && memcmp(a->text, b->text, a->bytes) == 0;
}

/* Compare on a scratch copy only. Never expand the bytes written back. */
static int matches(const WCHAR *start, size_t length, const WCHAR *folder) {
    while (length && (*start == L' ' || *start == L'\t')) { ++start; --length; }
    while (length && (start[length-1] == L' ' || start[length-1] == L'\t')) --length;
    if (length >= 2 && *start == L'"' && start[length-1] == L'"') {
        ++start;
        length -= 2;
    }
    memcpy(segment, start, length * sizeof(WCHAR));
    segment[length] = 0;
    WCHAR *path = segment;
    if (before.type == REG_EXPAND_SZ && wcschr(segment, L'%')) {
        DWORD count = ExpandEnvironmentStringsW(segment, expanded, CAPACITY);
        if (!count || count > CAPACITY) return -1;
        path = expanded;
    }
    for (WCHAR *p = path; *p; ++p) if (*p == L'/') *p = L'\\';
    length = wcslen(path);
    while (length && path[length-1] == L'\\') path[--length] = 0;
    return CompareStringOrdinal(path, -1, folder, -1, TRUE) == CSTR_EQUAL;
}

/* Return the ownership code for this install, or -1 to fail before staging.
   Removing a PATH segment requires an exact, unambiguous match. */
int WINAPI PlanPath(const WCHAR *folder, int owner, int remove) {
    planned = 0;
    if (!folder || !*folder || wcspbrk(folder, L";\"%") || owner < EXISTING
        || owner > TRAILING_SEPARATOR || !read_path(&before)) return -1;
    after = before;
    const size_t n = wcslen(before.text), len = wcslen(folder);
    size_t start = 0, position = 0;
    int exact = 0, equivalent = 0, quoted = 0;
    for (size_t i = 0; i <= n; ++i) {
        if (before.text[i] == L'"') quoted = !quoted;
        if (quoted || (i < n && before.text[i] != L';')) continue;
        if (i - start == len && !wcsncmp(before.text + start, folder, len)) {
            ++exact;
            position = start;
        } else if (!remove) {
            int match = matches(before.text + start, i - start, folder);
            if (match < 0) return -1;
            equivalent |= match;
        }
        start = i + 1;
    }
    if (quoted) return -1;
    if (remove) {
        if (owner != EXISTING && exact == 1) {
            size_t end = position + len;
            if (end < n) ++end;
            else if (position && owner != TRAILING_SEPARATOR) --position;
            memmove(after.text + position, before.text + end, (n - end + 1) * sizeof(WCHAR));
            if (!after.text[0] && owner == CREATED) after.type = 0;
        }
    } else if (exact || equivalent) {
        if (exact != 1) owner = EXISTING;
    } else {
        if (!before.type) after.type = REG_EXPAND_SZ;
        owner = !before.type ? CREATED : !n ? EMPTY :
            before.text[n-1] == L';' ? TRAILING_SEPARATOR : APPENDED;
        size_t offset = n + (owner == APPENDED);
        if (offset + len + 1 > CAPACITY) return -1;
        if (owner == APPENDED) after.text[n] = L';';
        memcpy(after.text + offset, folder, (len + 1) * sizeof(WCHAR));
    }
    after.bytes = after.type ? (DWORD)((wcslen(after.text) + 1) * sizeof(WCHAR)) : 0;
    planned = 1;
    return owner;
}

/* Never rewrite another program's intervening change, including on rollback.
   Return 0 for failure, 1 for no change, 2 for a successful registry write. */
int WINAPI ApplyPath(int undo) {
    const Value *old = undo ? &after : &before;
    const Value *next = undo ? &before : &after;
    if (!planned || !read_path(&current) || !equal_value(old, &current)) return 0;
    if (equal_value(old, next)) return 1;
    HKEY key;
    if (RegCreateKeyExW(HKEY_CURRENT_USER, L"Environment", 0, NULL, 0, KEY_SET_VALUE,
                        NULL, &key, NULL) != ERROR_SUCCESS) return 0;
    LSTATUS rc = next->type
        ? RegSetValueExW(key, L"Path", 0, next->type, (const BYTE *)next->text, next->bytes)
        : RegDeleteValueW(key, L"Path");
    RegCloseKey(key);
    return rc == ERROR_SUCCESS ? 2 : 0;
}
