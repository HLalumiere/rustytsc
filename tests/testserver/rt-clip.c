/**
 * rt-server's module for the clipboard (cliprdr, MS-RDPECLIP), for scripts/clip-smoke.sh.
 * Licensed as rt-server.c (Apache-2.0).
 *
 * Opened when the client joins the channel (else "clip not joined"): capabilities with
 * long format names and file copy (streams, no file paths, huge files), then Monitor
 * Ready. With --clip-locks also the clipboard's locks, used as Windows does: what the
 * client locks of ours is kept for it, and each list of files it offers is locked as it
 * comes, until another has come and nothing of the old one is read. Logged, one line each: the client's capabilities, every format list it sends,
 * every data response (format, size, sha256, and what it holds: short text decoded, a
 * small picture's pixels, a file list's names and sizes), every data and file contents
 * request it makes of ours and what was sent back. Commands (FIFO, "clip ..."):
 *   clip text TEXT       our clipboard holds TEXT (UTF-8 as given) as CF_UNICODETEXT
 *   clip offer KIND...   our clipboard holds these, each a known content (clip-smoke.sh
 *                        knows them too): text (accents and an emoji), big (about 1 MB
 *                        of text), toobig (text of just over 64 MiB, past the client's
 *                        limit), dib (a 3x2 picture: CF_DIB, 24 bits, bottom-up), dibv5
 *                        (the same as CF_DIBV5: 32 bits, BI_BITFIELDS, top-down), png (the
 *                        same as "PNG"), html ("HTML Format"), rtf ("Rich Text
 *                        Format"), files (two files), huge (a file of 1 PiB
 *                        declared; huge=BYTES, of that size, over 16 MiB), unsized (a
 *                        file with no size listed, 1 PiB when asked; unsized=BYTES,
 *                        that when asked), file=N:BYTES (one file, "file-N.bin", of
 *                        that size, N from 2 on, 64 MiB at most), none (empty).
 *                        Past the first 16 MiB of the others, ranges are refused: a
 *                        client that copies a huge one anyway stops there
 *   clip get FORMAT      ask the client for its data in FORMAT: a number (0x.. or
 *                        decimal), a name from its last list, or text (13) or dib (8)
 *   clip read INDEX      read the client's file INDEX (of the last file list it sent us)
 *                        whole: its size, then ranges; logged with its sha256
 *   clip read cancel     give up the read under way (so does a new file list, where
 *                        there are no locks)
 *   clip pause on|off    the read under way asks for no more (off: it goes on)
 *   clip withhold on|off the client's data requests go unanswered
 *   clip corrupt on|off  one byte of what is sent or received is changed (a control: the
 *                        checks on it must fail)
 *   clip delay MS        each file range sent waits that long first
 * Each is answered "connection N: clip ...".
 */
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <winpr/crt.h>
#include <winpr/crypto.h>
#include <winpr/shell.h>
#include <winpr/synch.h>
#include <winpr/wtsapi.h>

#include <freerdp/channels/cliprdr.h>
#include <freerdp/server/cliprdr.h>
#include <freerdp/utils/cliprdr_utils.h>

#include "rt-server.h"

#define CF_TEXT_ID 1
#define CF_DIB_ID 8
#define CF_UNICODE_ID 13
#define CF_DIBV5_ID 17
/* Our ids for the registered formats (any unused id from 0xC000). */
#define ID_HTML 0xC100
#define ID_RTF 0xC101
#define ID_FILES 0xC102
#define ID_CONTENTS 0xC103
#define ID_PNG 0xC104

#define MAX_FORMATS 32
#define MAX_FILES 8
/* The locks a client may have on our clipboard at once (rustytsc has 5 at most). */
#define MAX_LOCKS 16
/* What the server asks of a client's file at once. */
#define READ_CHUNK (256 * 1024)
/* The largest client file it reads. */
#define READ_MAX (256ULL * 1024 * 1024)
/* The "huge" and "unsized" files: 1 PiB (or huge=BYTES, unsized=BYTES). */
#define HUGE_SIZE (1ULL << 50)
/* Past this, a file's ranges are refused: a client that copies a huge file anyway stops
 * there, and never fills a disk. */
#define SERVE_MAX (16ULL * 1024 * 1024)
/* The largest "file=N:BYTES", which is served whole. */
#define FILE_MAX (64ULL * 1024 * 1024)
/* Lines of the "big" text: about 1 MB (68 bytes a line with LF). */
#define BIG_LINES 15420
/* The "toobig" text: as many UTF-16 characters, and a NUL: 2 bytes past the client's
 * 64 MiB. */
#define TOOBIG_CHARS (32ULL * 1024 * 1024)

/* One format we hold, with its data (the files: their list). */
typedef struct
{
	UINT32 id;
	const char* name;
	BYTE* data;
	size_t len;
	size_t corrupt_at; /* the byte "corrupt" changes */
} rtFormat;

/* One file we offer: its name, size, whether the list gives the size, and which of
 * content_byte's files it holds. */
typedef struct
{
	char name[32];
	UINT64 size;
	BOOL sized;
	UINT32 content;
} rtFile;

/* What the client locked: our files as they were then. */
typedef struct
{
	UINT32 id;
	rtFile files[MAX_FILES];
	size_t nfiles;
} rtLock;

/* --clip-locks: whether we do locks. */
static BOOL g_locks = FALSE;

typedef struct
{
	rtPeerContext* c;
	CliprdrServerContext* ctx;
	BOOL started;
	CRITICAL_SECTION lock; /* the rest: the channel's thread and the connection's share it */
	rtFormat ours[8];
	size_t nours;
	rtFile files[MAX_FILES];
	size_t nfiles;
	rtLock locked[MAX_LOCKS];
	size_t nlocked;
	/* The client's last format list. */
	UINT32 theirs[MAX_FORMATS];
	char their_names[MAX_FORMATS][64];
	size_t ntheirs;
	UINT32 requested; /* our data request's format, 0 for none */
	/* The client's last file list (its FileGroupDescriptorW). */
	FILEDESCRIPTORW* their_files;
	UINT32 ntheir_files;
	UINT32 their_lock; /* our lock on them, 0 for none */
	UINT32 next_lock;
	/* A read of one of the client's files. */
	BOOL reading;
	BOOL paused, waits; /* "clip pause", and that the read has a request to send after it */
	char read_name[300];
	UINT32 read_lock;
	UINT32 read_index, read_stream;
	UINT64 read_size, read_at;
	BOOL read_sized;
	WINPR_DIGEST_CTX* read_digest;
	UINT32 next_stream;
	BOOL withhold, corrupt;
	UINT32 delay_ms;
	HANDLE stopping; /* set when the connection goes: a "delay" ends at once */
} rtClip;

static rtClip* clip_of(rtPeerContext* c)
{
	return (rtClip*)c->m[RT_CLIP];
}

/* ---- Content both sides know (clip-smoke.sh makes the same) ---------------------------- */

/* The "text" offer. */
static const char OFFER_TEXT[] = "Grüße, déjà vu — naïve café 你好 🦀";

/* Byte i of the offered file with content `index` (its place in the list, unless it is a
 * "file=N"). */
static BYTE content_byte(UINT32 index, UINT64 i)
{
	return (BYTE)((i * 31u + index * 17u + (i >> 8)) & 0xFF);
}

/* ---- Small helpers ------------------------------------------------------------------- */

static void hex_sha256(const BYTE* data, size_t len, char out[65])
{
	BYTE d[WINPR_SHA256_DIGEST_LENGTH] = { 0 };
	out[0] = '\0';
	if (!winpr_Digest(WINPR_MD_SHA256, data, len, d, sizeof(d)))
	{
		(void)snprintf(out, 65, "unavailable");
		return;
	}
	for (size_t i = 0; i < sizeof(d); i++)
		(void)snprintf(out + 2 * i, 3, "%02x", d[i]);
}

/* UTF-8 to UTF-16LE (as bytes), line ends as given, NUL-terminated. */
static BYTE* utf16_of(const char* s, size_t* len)
{
	size_t n = 0;
	WCHAR* w = ConvertUtf8ToWCharAlloc(s, &n);
	if (!w)
		return NULL;
	*len = (n + 1) * sizeof(WCHAR);
	BYTE* out = malloc(*len);
	if (out)
	{
		for (size_t i = 0; i <= n; i++)
		{
			out[2 * i] = (BYTE)(w[i] & 0xFF);
			out[2 * i + 1] = (BYTE)(w[i] >> 8);
		}
	}
	free(w);
	return out;
}

/* Append one character to `out` (size `cap`, at `*at`), escaped for a log line: \\ \" \r
 * \n \t and other controls as \xNN; anything else as UTF-8. Nothing when it won't fit. */
static void put_escaped(char* out, size_t cap, size_t* at, UINT32 ch)
{
	char tmp[8] = { 0 };
	size_t n = 0;
	if (ch == '\\' || ch == '"')
		n = (size_t)snprintf(tmp, sizeof(tmp), "\\%c", (char)ch);
	else if (ch == '\r')
		n = (size_t)snprintf(tmp, sizeof(tmp), "\\r");
	else if (ch == '\n')
		n = (size_t)snprintf(tmp, sizeof(tmp), "\\n");
	else if (ch == '\t')
		n = (size_t)snprintf(tmp, sizeof(tmp), "\\t");
	else if (ch < 0x20 || ch == 0x7F)
		n = (size_t)snprintf(tmp, sizeof(tmp), "\\x%02x", (unsigned)ch);
	else if (ch < 0x80)
		tmp[n++] = (char)ch;
	else if (ch < 0x800)
	{
		tmp[n++] = (char)(0xC0 | (ch >> 6));
		tmp[n++] = (char)(0x80 | (ch & 0x3F));
	}
	else if (ch < 0x10000)
	{
		tmp[n++] = (char)(0xE0 | (ch >> 12));
		tmp[n++] = (char)(0x80 | ((ch >> 6) & 0x3F));
		tmp[n++] = (char)(0x80 | (ch & 0x3F));
	}
	else
	{
		tmp[n++] = (char)(0xF0 | (ch >> 18));
		tmp[n++] = (char)(0x80 | ((ch >> 12) & 0x3F));
		tmp[n++] = (char)(0x80 | ((ch >> 6) & 0x3F));
		tmp[n++] = (char)(0x80 | (ch & 0x3F));
	}
	if (*at + n + 1 > cap)
		return;
	memcpy(out + *at, tmp, n);
	*at += n;
	out[*at] = '\0';
}

/* UTF-16LE text up to its first NUL, escaped (an unpaired surrogate as U+FFFD). FALSE
 * when it doesn't fit in `cap`. */
static BOOL text_of_utf16(const BYTE* d, size_t len, char* out, size_t cap)
{
	size_t at = 0;
	out[0] = '\0';
	for (size_t i = 0; i + 1 < len; i += 2)
	{
		UINT32 u = d[i] | ((UINT32)d[i + 1] << 8);
		if (u == 0)
			break;
		if (u >= 0xD800 && u < 0xDC00 && i + 3 < len)
		{
			const UINT32 lo = d[i + 2] | ((UINT32)d[i + 3] << 8);
			if (lo >= 0xDC00 && lo < 0xE000)
			{
				u = 0x10000 + ((u - 0xD800) << 10) + (lo - 0xDC00);
				i += 2;
			}
			else
				u = 0xFFFD;
		}
		else if (u >= 0xD800 && u < 0xE000)
			u = 0xFFFD;
		const size_t before = at;
		put_escaped(out, cap, &at, u);
		if (at == before)
			return FALSE;
	}
	return TRUE;
}

/* 8-bit text (UTF-8 or ASCII) up to its first NUL, escaped. FALSE when it doesn't fit. */
static BOOL text_of_bytes(const BYTE* d, size_t len, char* out, size_t cap)
{
	size_t at = 0;
	out[0] = '\0';
	for (size_t i = 0; i < len && d[i]; i++)
	{
		const BYTE b = d[i];
		const size_t before = at;
		if (b >= 0x80)
		{
			/* UTF-8 passes as it is. */
			if (at + 2 > cap)
				return FALSE;
			out[at++] = (char)b;
			out[at] = '\0';
			continue;
		}
		put_escaped(out, cap, &at, b);
		if (at == before)
			return FALSE;
	}
	return TRUE;
}

/* A file name (UTF-16, NUL-terminated within 260) as UTF-8, escaped. */
static void name_of(const WCHAR* w, char* out, size_t cap)
{
	BYTE b[520] = { 0 };
	for (size_t i = 0; i < 260; i++)
	{
		b[2 * i] = (BYTE)(w[i] & 0xFF);
		b[2 * i + 1] = (BYTE)(w[i] >> 8);
	}
	if (!text_of_utf16(b, sizeof(b), out, cap))
		(void)snprintf(out, cap, "(too long)");
}

/* ---- Our clipboard ------------------------------------------------------------------- */

static void forget_ours(rtClip* k)
{
	for (size_t i = 0; i < k->nours; i++)
		free(k->ours[i].data);
	memset(k->ours, 0, sizeof(k->ours));
	k->nours = 0;
	k->nfiles = 0;
}

/* Take `data` (len bytes, ours to free) as format `id` (named or not). FALSE: no room or
 * no data. */
static BOOL hold(rtClip* k, UINT32 id, const char* name, BYTE* data, size_t len, size_t corrupt_at)
{
	if (!data || k->nours >= ARRAYSIZE(k->ours))
	{
		free(data);
		return FALSE;
	}
	k->ours[k->nours++] = (rtFormat){ id, name, data, len, corrupt_at < len ? corrupt_at : 0 };
	return TRUE;
}

static BYTE* copy_of(const void* p, size_t len)
{
	BYTE* d = malloc(len ? len : 1);
	if (d && len)
		memcpy(d, p, len);
	return d;
}

/* The "big" text, UTF-16LE with CR LF, NUL-terminated. */
static BYTE* big_text(size_t* len)
{
	const size_t line = 69; /* "line 000000: ", the sentence and its digits, CR LF */
	char* s = malloc(BIG_LINES * line + 1);
	if (!s)
		return NULL;
	size_t at = 0;
	for (unsigned i = 0; i < BIG_LINES; i++)
		at += (size_t)snprintf(s + at, line + 1,
		                       "line %06u: the quick brown fox jumps over the lazy dog 0123456789\r\n", i);
	BYTE* out = utf16_of(s, len);
	free(s);
	return out;
}

/* The 3x2 picture (RGB): top row red, green, blue; bottom row yellow, magenta, cyan. */
static const BYTE PICTURE[2][3][3] = { { { 0xFF, 0, 0 }, { 0, 0xFF, 0 }, { 0, 0, 0xFF } },
	                                   { { 0xFF, 0xFF, 0 }, { 0xFF, 0, 0xFF }, { 0, 0xFF, 0xFF } } };

/* The picture as a CF_DIB: 24 bits, bottom-up, rows padded to 4 bytes. */
static BYTE* dib_picture(size_t* len)
{
	const BYTE(*rows)[3][3] = PICTURE;
	const size_t stride = 12;
	*len = 40 + 2 * stride;
	BYTE* d = calloc(1, *len);
	if (!d)
		return NULL;
	const UINT32 head[] = { 40, 3, 2 };
	memcpy(d, head, sizeof(head));
	d[12] = 1;  /* planes */
	d[14] = 24; /* bits */
	const UINT32 size = 2 * stride;
	memcpy(d + 20, &size, 4);
	for (size_t y = 0; y < 2; y++)
	{
		BYTE* row = d + 40 + (1 - y) * stride; /* bottom-up: the top row last */
		for (size_t x = 0; x < 3; x++)
		{
			row[3 * x] = rows[y][x][2];
			row[3 * x + 1] = rows[y][x][1];
			row[3 * x + 2] = rows[y][x][0];
		}
	}
	return d;
}

static void put32(BYTE* d, UINT32 v)
{
	memcpy(d, &v, 4);
}

/* The picture as a CF_DIBV5, as Windows puts screenshots on the clipboard: a 124-byte
 * BITMAPV5HEADER (BI_BITFIELDS, BGRA masks, sRGB), 32 bits, top-down (a negative
 * height), every pixel opaque. */
static BYTE* dibv5_picture(size_t* len)
{
	*len = 124 + 2 * 12;
	BYTE* d = calloc(1, *len);
	if (!d)
		return NULL;
	put32(d, 124);
	put32(d + 4, 3);
	put32(d + 8, (UINT32)-2); /* top-down */
	d[12] = 1;
	d[14] = 32;
	put32(d + 16, 3); /* BI_BITFIELDS */
	put32(d + 20, 2 * 12);
	put32(d + 40, 0x00FF0000);
	put32(d + 44, 0x0000FF00);
	put32(d + 48, 0x000000FF);
	put32(d + 52, 0xFF000000);
	put32(d + 56, 0x73524742); /* LCS_sRGB */
	put32(d + 108, 4);         /* LCS_GM_IMAGES */
	for (size_t y = 0; y < 2; y++)
		for (size_t x = 0; x < 3; x++)
		{
			BYTE* px = d + 124 + y * 12 + x * 4;
			px[0] = PICTURE[y][x][2];
			px[1] = PICTURE[y][x][1];
			px[2] = PICTURE[y][x][0];
			px[3] = 0xFF;
		}
	return d;
}

static UINT32 crc32_of(const BYTE* d, size_t n)
{
	UINT32 c = 0xFFFFFFFF;
	for (size_t i = 0; i < n; i++)
	{
		c ^= d[i];
		for (int k = 0; k < 8; k++)
			c = (c >> 1) ^ (0xEDB88320u & (0u - (c & 1)));
	}
	return ~c;
}

static void put32be(BYTE* d, UINT32 v)
{
	d[0] = (BYTE)(v >> 24);
	d[1] = (BYTE)(v >> 16);
	d[2] = (BYTE)(v >> 8);
	d[3] = (BYTE)v;
}

/* A PNG chunk at d: length, kind, body (already at d + 8), CRC. Its whole size. */
static size_t png_chunk(BYTE* d, const char* kind, size_t n)
{
	put32be(d, (UINT32)n);
	memcpy(d + 4, kind, 4);
	put32be(d + 8 + n, crc32_of(d + 4, n + 4));
	return n + 12;
}

/* The picture as a PNG: RGB, 8 bits, its zlib data stored (not compressed), byte for
 * byte what clipdata.py png makes. */
static BYTE* png_picture(size_t* len)
{
	BYTE raw[2 * 10] = { 0 };
	for (size_t y = 0; y < 2; y++)
		memcpy(raw + y * 10 + 1, PICTURE[y], 9); /* filter 0, then the row */
	UINT32 a = 1, b = 0;
	for (size_t i = 0; i < sizeof(raw); i++)
	{
		a = (a + raw[i]) % 65521;
		b = (b + a) % 65521;
	}
	const size_t zlen = 2 + 5 + sizeof(raw) + 4;
	*len = 8 + (12 + 13) + (12 + zlen) + 12;
	BYTE* d = calloc(1, *len);
	if (!d)
		return NULL;
	size_t at = 0;
	memcpy(d, "\x89PNG\r\n\x1a\n", 8);
	at = 8;
	BYTE* h = d + at + 8;
	put32be(h, 3);
	put32be(h + 4, 2);
	h[8] = 8; /* depth */
	h[9] = 2; /* RGB */
	at += png_chunk(d + at, "IHDR", 13);
	BYTE* z = d + at + 8;
	z[0] = 0x78;
	z[1] = 0x01;
	z[2] = 0x01; /* the last block, stored */
	z[3] = (BYTE)sizeof(raw);
	z[4] = 0;
	z[5] = (BYTE)~sizeof(raw);
	z[6] = 0xFF;
	memcpy(z + 7, raw, sizeof(raw));
	put32be(z + 7 + sizeof(raw), (b << 16) | a);
	at += png_chunk(d + at, "IDAT", zlen);
	at += png_chunk(d + at, "IEND", 0);
	*len = at;
	return d;
}

/* The "toobig" text: TOOBIG_CHARS of "x" as UTF-16LE, NUL-terminated. */
static BYTE* toobig_text(size_t* len)
{
	*len = (size_t)(TOOBIG_CHARS + 1) * 2;
	BYTE* d = calloc(1, *len);
	if (!d)
		return NULL;
	for (size_t i = 0; i < TOOBIG_CHARS; i++)
		d[2 * i] = 'x';
	return d;
}

/* CF_HTML of a fragment: the header's offsets, then the document, NUL-terminated. Sets
 * `*frag_at` to where the fragment starts. */
static BYTE* cf_html(const char* fragment, size_t* len, size_t* frag_at)
{
	char body[512] = { 0 };
	const int bn = snprintf(body, sizeof(body),
	                        "<html><body>\r\n<!--StartFragment-->%s<!--EndFragment-->\r\n</body></html>",
	                        fragment);
	const char* start = strstr(body, "<!--StartFragment-->");
	const char* end = strstr(body, "<!--EndFragment-->");
	if (bn < 0 || (size_t)bn >= sizeof(body) || !start || !end)
		return NULL; /* the fragment doesn't fit */
	const char* fmt = "Version:0.9\r\nStartHTML:%010zu\r\nEndHTML:%010zu\r\nStartFragment:%010zu\r\n"
	                  "EndFragment:%010zu\r\n";
	char head[256] = { 0 };
	const size_t hlen =
	    (size_t)snprintf(head, sizeof(head), fmt, (size_t)0, (size_t)0, (size_t)0, (size_t)0);
	const size_t blen = strlen(body);
	const size_t sf = (size_t)(start - body) + 20;
	const size_t ef = (size_t)(end - body);
	(void)snprintf(head, sizeof(head), fmt, hlen, hlen + blen, hlen + sf, hlen + ef);
	*len = hlen + blen + 1;
	BYTE* d = malloc(*len);
	if (!d)
		return NULL;
	memcpy(d, head, hlen);
	memcpy(d + hlen, body, blen + 1);
	*frag_at = hlen + sf;
	return d;
}

/* The file list (FileGroupDescriptorW) of k->files. */
static BYTE* file_list(rtClip* k, size_t* len)
{
	FILEDESCRIPTORW fd[MAX_FILES] = { 0 };
	for (size_t i = 0; i < k->nfiles; i++)
	{
		fd[i].dwFlags = FD_ATTRIBUTES | FD_WRITESTIME | FD_SHOWPROGRESSUI;
		if (k->files[i].sized)
			fd[i].dwFlags |= FD_FILESIZE;
		fd[i].dwFileAttributes = FILE_ATTRIBUTE_NORMAL;
		/* 2026-01-01 00:00:00 UTC as a FILETIME. */
		const UINT64 t = 134116992000000000ULL;
		fd[i].ftLastWriteTime.dwLowDateTime = (UINT32)t;
		fd[i].ftLastWriteTime.dwHighDateTime = (UINT32)(t >> 32);
		fd[i].nFileSizeHigh = k->files[i].sized ? (UINT32)(k->files[i].size >> 32) : 0;
		fd[i].nFileSizeLow = k->files[i].sized ? (UINT32)k->files[i].size : 0;
		if (ConvertUtf8ToWChar(k->files[i].name, fd[i].cFileName, ARRAYSIZE(fd[i].cFileName)) < 0)
			return NULL;
	}
	BYTE* out = NULL;
	UINT32 n = 0;
	const UINT32 flags = CB_STREAM_FILECLIP_ENABLED | CB_HUGE_FILE_SUPPORT_ENABLED;
	if (cliprdr_serialize_file_list_ex(flags, fd, (UINT32)k->nfiles, &out, &n) != CHANNEL_RC_OK)
	{
		free(out);
		return NULL;
	}
	*len = n;
	return out;
}

/* Hold one KIND more. FALSE: not a kind, or it couldn't. */
static BOOL offer_kind(rtClip* k, const char* kind)
{
	size_t len = 0, at = 0;
	if (strcmp(kind, "text") == 0)
	{
		BYTE* d = utf16_of(OFFER_TEXT, &len);
		return hold(k, CF_UNICODE_ID, NULL, d, len, 0);
	}
	if (strcmp(kind, "big") == 0)
	{
		BYTE* d = big_text(&len);
		return hold(k, CF_UNICODE_ID, NULL, d, len, len / 2 & ~(size_t)1);
	}
	if (strcmp(kind, "toobig") == 0)
	{
		BYTE* d = toobig_text(&len);
		return hold(k, CF_UNICODE_ID, NULL, d, len, 0);
	}
	if (strcmp(kind, "dib") == 0)
	{
		BYTE* d = dib_picture(&len);
		return hold(k, CF_DIB_ID, NULL, d, len, 40);
	}
	if (strcmp(kind, "dibv5") == 0)
	{
		BYTE* d = dibv5_picture(&len);
		return hold(k, CF_DIBV5_ID, NULL, d, len, 124);
	}
	if (strcmp(kind, "png") == 0)
	{
		BYTE* d = png_picture(&len);
		return hold(k, ID_PNG, "PNG", d, len, 8 + 25 + 8 + 7 + 2); /* a pixel's byte */
	}
	if (strcmp(kind, "html") == 0)
	{
		BYTE* d = cf_html("<b>bold</b> <i>italic</i> café", &len, &at);
		return hold(k, ID_HTML, "HTML Format", d, len, at + 3);
	}
	if (strcmp(kind, "rtf") == 0)
	{
		static const char rtf[] = "{\\rtf1\\ansi{\\b bold} {\\i italic}}";
		return hold(k, ID_RTF, "Rich Text Format", copy_of(rtf, sizeof(rtf)), sizeof(rtf), 12);
	}
	const BOOL huge = strcmp(kind, "huge") == 0 || strncmp(kind, "huge=", 5) == 0;
	const BOOL unsized = strcmp(kind, "unsized") == 0 || strncmp(kind, "unsized=", 8) == 0;
	const BOOL one = strncmp(kind, "file=", 5) == 0;
	if (strcmp(kind, "files") == 0 || one || huge || unsized)
	{
		if (k->nfiles)
			return FALSE; /* one list at a time */
		if (strcmp(kind, "files") == 0)
		{
			k->files[0] = (rtFile){ "alpha.txt", 70000, TRUE, 0 };
			k->files[1] = (rtFile){ "beta é.bin", 1500000, TRUE, 1 };
			k->nfiles = 2;
		}
		else if (one)
		{
			/* file=N:BYTES */
			char* end = NULL;
			errno = 0;
			const unsigned long n = strtoul(kind + 5, &end, 10);
			if (!end || *end != ':' || end == kind + 5 || n < 2 || n > 9999)
				return FALSE;
			const char* bytes = end + 1;
			const UINT64 size = strtoull(bytes, &end, 10);
			if (!end || *end || end == bytes || errno || size > FILE_MAX)
				return FALSE;
			k->files[0] = (rtFile){ "", size, TRUE, (UINT32)n };
			(void)snprintf(k->files[0].name, sizeof(k->files[0].name), "file-%lu.bin", n);
			k->nfiles = 1;
		}
		else
		{
			/* huge[=BYTES], unsized[=BYTES]: over 16 MiB. */
			UINT64 size = HUGE_SIZE;
			const char* eq = strchr(kind, '=');
			if (eq)
			{
				char* end = NULL;
				errno = 0;
				size = strtoull(eq + 1, &end, 10);
				if (!end || *end || end == eq + 1 || errno || size <= SERVE_MAX)
					return FALSE;
			}
			k->files[0] = (rtFile){ "", size, huge, 0 };
			(void)snprintf(k->files[0].name, sizeof(k->files[0].name), "%s",
			               huge ? "huge.bin" : "unsized.bin");
			k->nfiles = 1;
		}
		BYTE* d = file_list(k, &len);
		if (!hold(k, ID_FILES, "FileGroupDescriptorW", d, len, 0))
			return FALSE;
		return hold(k, ID_CONTENTS, "FileContents", copy_of("", 0), 0, 0);
	}
	return FALSE;
}

/* Send our format list (the formats held), under the lock. */
static UINT send_list(rtClip* k)
{
	CLIPRDR_FORMAT f[ARRAYSIZE(k->ours)] = { 0 };
	CLIPRDR_FORMAT_LIST list = { 0 };
	list.common.msgType = CB_FORMAT_LIST;
	for (size_t i = 0; i < k->nours; i++)
	{
		f[i].formatId = k->ours[i].id;
		f[i].formatName = (char*)k->ours[i].name;
	}
	list.numFormats = (UINT32)k->nours;
	list.formats = f;
	return k->ctx->ServerFormatList(k->ctx, &list);
}

static const rtFormat* held(rtClip* k, UINT32 id)
{
	for (size_t i = 0; i < k->nours; i++)
		if (k->ours[i].id == id)
			return &k->ours[i];
	return NULL;
}

/* ---- What the client sends ------------------------------------------------------------ */

static UINT on_client_caps(CliprdrServerContext* ctx, const CLIPRDR_CAPABILITIES* caps)
{
	rtClip* k = ctx->custom;
	UINT32 flags = 0;
	const CLIPRDR_GENERAL_CAPABILITY_SET* g =
	    (const CLIPRDR_GENERAL_CAPABILITY_SET*)caps->capabilitySets;
	if (caps->cCapabilitiesSets >= 1 && g && g->capabilitySetType == CB_CAPSTYPE_GENERAL)
		flags = g->generalFlags;
	rt_say("connection %u: clip client capabilities flags=0x%" PRIx32
	       " long-names=%s files=%s no-file-paths=%s huge-files=%s lock=%s",
	       k->c->id, flags, (flags & CB_USE_LONG_FORMAT_NAMES) ? "yes" : "no",
	       (flags & CB_STREAM_FILECLIP_ENABLED) ? "yes" : "no",
	       (flags & CB_FILECLIP_NO_FILE_PATHS) ? "yes" : "no",
	       (flags & CB_HUGE_FILE_SUPPORT_ENABLED) ? "yes" : "no",
	       (flags & CB_CAN_LOCK_CLIPDATA) ? "yes" : "no");
	return CHANNEL_RC_OK;
}

/* A string the client sent (UTF-8), escaped for a log line (a newline in it can't make a
 * line of its own). */
static void escaped(const char* s, size_t max, char* out, size_t cap)
{
	if (!text_of_bytes((const BYTE*)s, strnlen(s, max), out, cap))
		(void)snprintf(out, cap, "(too long)");
}

static UINT on_temp_dir(CliprdrServerContext* ctx, const CLIPRDR_TEMP_DIRECTORY* t)
{
	rtClip* k = ctx->custom;
	char dir[300] = { 0 };
	escaped(t->szTempDir, sizeof(t->szTempDir), dir, sizeof(dir));
	rt_say("connection %u: clip client temp directory \"%s\"", k->c->id, dir);
	return CHANNEL_RC_OK;
}

/* Give back our lock on a list of the client's files (not under the lock: it sends). */
static UINT unlock_theirs(rtClip* k, UINT32 id)
{
	if (!id)
		return CHANNEL_RC_OK;
	CLIPRDR_UNLOCK_CLIPBOARD_DATA u = { 0 };
	u.common.msgType = CB_UNLOCK_CLIPDATA;
	u.clipDataId = id;
	rt_say("connection %u: clip we unlock clip data %" PRIu32, k->c->id, id);
	return k->ctx->ServerUnlockClipboardData(k->ctx, &u);
}

/* The client offers something else, with files or not: the lock on its last files goes
 * once nothing of them is read, and the new ones are locked. */
static UINT lock_theirs(rtClip* k, BOOL files)
{
	if (!k->ctx->canLockClipData)
		return CHANNEL_RC_OK;
	EnterCriticalSection(&k->lock);
	const UINT32 last = k->their_lock;
	const BOOL used = k->reading && k->read_lock == last;
	const UINT32 id = k->their_lock = files ? ++k->next_lock : 0;
	LeaveCriticalSection(&k->lock);
	const UINT rc = used ? CHANNEL_RC_OK : unlock_theirs(k, last);
	if (rc != CHANNEL_RC_OK || !id)
		return rc;
	CLIPRDR_LOCK_CLIPBOARD_DATA l = { 0 };
	l.common.msgType = CB_LOCK_CLIPDATA;
	l.clipDataId = id;
	rt_say("connection %u: clip we lock clip data %" PRIu32, k->c->id, id);
	return k->ctx->ServerLockClipboardData(k->ctx, &l);
}

static UINT on_client_list(CliprdrServerContext* ctx, const CLIPRDR_FORMAT_LIST* list)
{
	rtClip* k = ctx->custom;
	char line[900] = { 0 };
	size_t at = 0;
	BOOL files = FALSE;
	EnterCriticalSection(&k->lock);
	k->ntheirs = 0;
	for (UINT32 i = 0; i < list->numFormats; i++)
	{
		const CLIPRDR_FORMAT* f = &list->formats[i];
		const char* name = (f->formatName && f->formatName[0]) ? f->formatName : NULL;
		if (name && strcmp(name, "FileGroupDescriptorW") == 0)
			files = TRUE;
		if (k->ntheirs < MAX_FORMATS)
		{
			k->theirs[k->ntheirs] = f->formatId;
			(void)snprintf(k->their_names[k->ntheirs], sizeof(k->their_names[0]), "%s",
			               name ? name : "");
			k->ntheirs++;
		}
		char shown[200] = { 0 };
		if (name)
			escaped(name, 256, shown, sizeof(shown));
		if (at < sizeof(line))
			at += (size_t)snprintf(line + at, sizeof(line) - at, "%s0x%" PRIx32 "%s%s%s",
			                       i ? ", " : "", f->formatId, name ? " \"" : "", shown,
			                       name ? "\"" : "");
	}
	LeaveCriticalSection(&k->lock);
	rt_say("connection %u: clip client formats: %s", k->c->id, list->numFormats ? line : "none");
	CLIPRDR_FORMAT_LIST_RESPONSE r = { 0 };
	r.common.msgType = CB_FORMAT_LIST_RESPONSE;
	r.common.msgFlags = CB_RESPONSE_OK;
	const UINT rc = ctx->ServerFormatListResponse(ctx, &r);
	return rc == CHANNEL_RC_OK ? lock_theirs(k, files) : rc;
}

static UINT on_client_list_response(CliprdrServerContext* ctx,
                                    const CLIPRDR_FORMAT_LIST_RESPONSE* r)
{
	rtClip* k = ctx->custom;
	rt_say("connection %u: clip client %s our formats", k->c->id,
	       (r->common.msgFlags & CB_RESPONSE_OK) ? "took" : "refused");
	return CHANNEL_RC_OK;
}

/* The client's lock `id` on our clipboard, taken out (under the lock). */
static BOOL take_lock(rtClip* k, UINT32 id)
{
	for (size_t i = 0; i < k->nlocked; i++)
	{
		if (k->locked[i].id != id)
			continue;
		k->locked[i] = k->locked[--k->nlocked];
		return TRUE;
	}
	return FALSE;
}

static UINT on_lock(CliprdrServerContext* ctx, const CLIPRDR_LOCK_CLIPBOARD_DATA* l)
{
	rtClip* k = ctx->custom;
	EnterCriticalSection(&k->lock);
	(void)take_lock(k, l->clipDataId);
	const BOOL room = k->nlocked < MAX_LOCKS;
	if (room)
	{
		rtLock* to = &k->locked[k->nlocked++];
		to->id = l->clipDataId;
		memcpy(to->files, k->files, sizeof(to->files));
		to->nfiles = k->nfiles;
	}
	const size_t n = k->nlocked;
	LeaveCriticalSection(&k->lock);
	rt_say("connection %u: clip client locks clip data %" PRIu32 "%s (%zu locked)", k->c->id,
	       l->clipDataId, room ? "" : ": too many", n);
	return CHANNEL_RC_OK;
}

static UINT on_unlock(CliprdrServerContext* ctx, const CLIPRDR_UNLOCK_CLIPBOARD_DATA* l)
{
	rtClip* k = ctx->custom;
	EnterCriticalSection(&k->lock);
	const BOOL known = take_lock(k, l->clipDataId);
	const size_t n = k->nlocked;
	LeaveCriticalSection(&k->lock);
	rt_say("connection %u: clip client unlocks clip data %" PRIu32 "%s (%zu locked)", k->c->id,
	       l->clipDataId, known ? "" : ": not locked", n);
	return CHANNEL_RC_OK;
}

/* The client pastes our format. */
static UINT on_client_data_request(CliprdrServerContext* ctx,
                                   const CLIPRDR_FORMAT_DATA_REQUEST* req)
{
	rtClip* k = ctx->custom;
	const UINT32 id = req->requestedFormatId;
	CLIPRDR_FORMAT_DATA_RESPONSE r = { 0 };
	r.common.msgType = CB_FORMAT_DATA_RESPONSE;
	BYTE* copy = NULL;
	char sha[65] = { 0 };
	EnterCriticalSection(&k->lock);
	const rtFormat* f = held(k, id);
	const BOOL withhold = k->withhold;
	if (f && !withhold)
	{
		copy = copy_of(f->data, f->len);
		if (copy && k->corrupt && f->len)
			copy[f->corrupt_at] ^= 0x01;
		r.common.dataLen = (UINT32)f->len;
	}
	LeaveCriticalSection(&k->lock);
	if (withhold)
	{
		rt_say("connection %u: clip client pastes 0x%" PRIx32 ": withheld", k->c->id, id);
		return CHANNEL_RC_OK;
	}
	if (!copy)
	{
		r.common.msgFlags = CB_RESPONSE_FAIL;
		r.common.dataLen = 0;
		rt_say("connection %u: clip client pastes 0x%" PRIx32 ": failed (not held)", k->c->id, id);
		return ctx->ServerFormatDataResponse(ctx, &r);
	}
	r.common.msgFlags = CB_RESPONSE_OK;
	r.requestedFormatData = copy;
	hex_sha256(copy, r.common.dataLen, sha);
	const UINT rc = ctx->ServerFormatDataResponse(ctx, &r);
	rt_say("connection %u: clip client pastes 0x%" PRIx32 ": sent %" PRIu32 " bytes sha256=%s%s",
	       k->c->id, id, r.common.dataLen, sha, rc == CHANNEL_RC_OK ? "" : " (send failed)");
	free(copy);
	return rc;
}

/* What a small DIB shows, top row first ("RRGGBB,..." with rows split by "/"), or why
 * not. */
static void describe_dib(const BYTE* d, size_t len, char* out, size_t cap)
{
	UINT32 hsize = 0, comp = 0;
	INT32 w = 0, h = 0;
	UINT16 bits = 0;
	if (len < 40)
	{
		(void)snprintf(out, cap, "dib too short");
		return;
	}
	memcpy(&hsize, d, 4);
	memcpy(&w, d + 4, 4);
	memcpy(&h, d + 8, 4);
	memcpy(&bits, d + 14, 2);
	memcpy(&comp, d + 16, 4);
	const size_t ah = (size_t)(h < 0 ? -(INT64)h : h);
	size_t at = (size_t)snprintf(out, cap, "dib %" PRId32 "x%zu %ubpp %s compression=%" PRIu32,
	                             w, ah, (unsigned)bits, h < 0 ? "top-down" : "bottom-up", comp);
	if (w <= 0 || ah == 0 || (size_t)w * ah > 64 || (bits != 24 && bits != 32) || hsize < 40 ||
	    hsize > len)
		return;
	const size_t off = hsize + (comp == 3 && hsize == 40 ? 12 : 0);
	const size_t bpp = bits / 8u, stride = ((size_t)w * bpp + 3) / 4 * 4;
	if (off + stride * ah > len)
	{
		(void)snprintf(out + at, cap - at, " (rows past the data)");
		return;
	}
	at += (size_t)snprintf(out + at, cap - at, " rows=");
	for (size_t y = 0; y < ah && at < cap; y++)
	{
		const size_t src = h < 0 ? y : ah - 1 - y;
		const BYTE* row = d + off + src * stride;
		for (size_t x = 0; x < (size_t)w && at < cap; x++)
			at += (size_t)snprintf(out + at, cap - at, "%s%02x%02x%02x", x ? "," : (y ? "/" : ""),
			                       row[x * bpp + 2], row[x * bpp + 1], row[x * bpp]);
	}
}

static void end_read(rtClip* k, const char* how);

/* The client's file list: kept for "clip read", and described. */
static void take_file_list(rtClip* k, const BYTE* d, size_t len, char* out, size_t cap)
{
	FILEDESCRIPTORW* fd = NULL;
	UINT32 n = 0;
	if (cliprdr_parse_file_list(d, (UINT32)len, &fd, &n) != CHANNEL_RC_OK)
	{
		(void)snprintf(out, cap, "files: not a file list");
		return;
	}
	size_t at = (size_t)snprintf(out, cap, "files %" PRIu32 ":", n);
	for (UINT32 i = 0; i < n && at < cap; i++)
	{
		char name[300] = { 0 };
		name_of(fd[i].cFileName, name, sizeof(name));
		const UINT64 size = ((UINT64)fd[i].nFileSizeHigh << 32) | fd[i].nFileSizeLow;
		if (fd[i].dwFlags & FD_FILESIZE)
			at += (size_t)snprintf(out + at, cap - at, "%s %" PRIu32 " \"%s\" %" PRIu64 " bytes",
			                       i ? "," : "", i, name, size);
		else
			at += (size_t)snprintf(out + at, cap - at, "%s %" PRIu32 " \"%s\" size not given",
			                       i ? "," : "", i, name);
	}
	EnterCriticalSection(&k->lock);
	if (k->reading && !k->read_lock)
		end_read(k, "given up (a new file list)");
	free(k->their_files);
	k->their_files = fd;
	k->ntheir_files = n;
	LeaveCriticalSection(&k->lock);
}

/* A CF_HTML header field's value ("Name:0000000123"), -1 when it isn't there. */
static long long html_field(const char* head, const char* name)
{
	const char* p = strstr(head, name);
	if (!p || p[strlen(name)] != ':')
		return -1;
	char* end = NULL;
	const long long v = strtoll(p + strlen(name) + 1, &end, 10);
	return end == p + strlen(name) + 1 ? -1 : v;
}

/* What CF_HTML's header says the fragment is, read by its offsets as Windows reads them:
 * "fragment=\"...\"", or why it can't be read. */
static void html_fragment(const BYTE* d, size_t len, char* out, size_t cap)
{
	char head[512] = { 0 };
	(void)snprintf(head, sizeof(head), "%.*s", (int)(len < sizeof(head) - 1 ? len : sizeof(head) - 1),
	               (const char*)d);
	const long long sh = html_field(head, "StartHTML"), eh = html_field(head, "EndHTML");
	const long long sf = html_field(head, "StartFragment"), ef = html_field(head, "EndFragment");
	if (sh < 0 || eh < 0 || sf < sh || ef < sf || eh < ef || (size_t)eh > len)
	{
		(void)snprintf(out, cap,
		               "html offsets wrong: StartHTML=%lld EndHTML=%lld StartFragment=%lld "
		               "EndFragment=%lld length=%zu",
		               sh, eh, sf, ef, len);
		return;
	}
	char t[600] = { 0 };
	if (!text_of_bytes(d + sf, (size_t)(ef - sf), t, sizeof(t)))
		(void)snprintf(t, sizeof(t), "(too long)");
	(void)snprintf(out, cap, "html fragment=\"%s\"", t);
}

/* The client's data, as asked for by "clip get". */
static UINT on_client_data(CliprdrServerContext* ctx, const CLIPRDR_FORMAT_DATA_RESPONSE* r)
{
	rtClip* k = ctx->custom;
	EnterCriticalSection(&k->lock);
	const UINT32 id = k->requested;
	k->requested = 0;
	const BOOL corrupt = k->corrupt;
	char name[64] = { 0 };
	for (size_t i = 0; i < k->ntheirs; i++)
		if (k->theirs[i] == id)
			(void)snprintf(name, sizeof(name), "%s", k->their_names[i]);
	LeaveCriticalSection(&k->lock);
	if (!(r->common.msgFlags & CB_RESPONSE_OK) || (!r->requestedFormatData && r->common.dataLen))
	{
		rt_say("connection %u: clip data 0x%" PRIx32 "%s%s%s: failed", k->c->id, id,
		       name[0] ? " \"" : "", name, name[0] ? "\"" : "");
		return CHANNEL_RC_OK;
	}
	const size_t len = r->common.dataLen;
	BYTE* d = copy_of(r->requestedFormatData, len);
	if (!d)
		return CHANNEL_RC_NO_MEMORY;
	/* The control: what arrived, changed (as if it had been damaged on the way). */
	if (corrupt && len)
		d[(id == CF_DIB_ID && len > 40) ? 40 : (len / 2 & ~(size_t)1)] ^= 0x01;
	char sha[65] = { 0 }, what[800] = { 0 };
	hex_sha256(d, len, sha);
	if (id == CF_UNICODE_ID)
	{
		char t[600] = { 0 };
		if (text_of_utf16(d, len, t, sizeof(t)))
			(void)snprintf(what, sizeof(what), " text=\"%s\"", t);
	}
	else if (id == CF_TEXT_ID || strcmp(name, "HTML Format") == 0 ||
	         strcmp(name, "Rich Text Format") == 0)
	{
		char t[700] = { 0 };
		const char* label = id == CF_TEXT_ID ? "text" : (name[0] == 'H' ? "html" : "rtf");
		if (label[0] == 'h')
		{
			/* The fragment, by the header's offsets: whether they hold. */
			html_fragment(d, len, t, sizeof(t));
			(void)snprintf(what, sizeof(what), " %s", t);
		}
		else if (text_of_bytes(d, len, t, sizeof(t)))
			(void)snprintf(what, sizeof(what), " %s=\"%s\"", label, t);
	}
	else if (id == CF_DIB_ID || id == CF_DIBV5_ID)
	{
		char t[700] = { 0 };
		describe_dib(d, len, t, sizeof(t));
		(void)snprintf(what, sizeof(what), " %s", t);
	}
	else if (strcmp(name, "FileGroupDescriptorW") == 0)
	{
		char t[700] = { 0 };
		take_file_list(k, d, len, t, sizeof(t));
		(void)snprintf(what, sizeof(what), " %s", t);
	}
	else if (strcmp(name, "PNG") == 0 && len >= 24 && memcmp(d, "\x89PNG", 4) == 0)
	{
		const UINT32 w = ((UINT32)d[16] << 24) | ((UINT32)d[17] << 16) | ((UINT32)d[18] << 8) | d[19];
		const UINT32 h = ((UINT32)d[20] << 24) | ((UINT32)d[21] << 16) | ((UINT32)d[22] << 8) | d[23];
		(void)snprintf(what, sizeof(what), " png %" PRIu32 "x%" PRIu32, w, h);
	}
	rt_say("connection %u: clip data 0x%" PRIx32 "%s%s%s: %zu bytes sha256=%s%s", k->c->id, id,
	       name[0] ? " \"" : "", name, name[0] ? "\"" : "", len, sha, what);
	free(d);
	return CHANNEL_RC_OK;
}

/* The client reads our file (through its FUSE mount, or a copy before the paste). */
static UINT on_client_contents_request(CliprdrServerContext* ctx,
                                       const CLIPRDR_FILE_CONTENTS_REQUEST* q)
{
	rtClip* k = ctx->custom;
	CLIPRDR_FILE_CONTENTS_RESPONSE r = { 0 };
	r.common.msgType = CB_FILECONTENTS_RESPONSE;
	r.streamId = q->streamId;
	BYTE size8[8] = { 0 };
	EnterCriticalSection(&k->lock);
	/* Our files as they are, or as the client locked them: those it names, and no others. */
	const rtFile* files = k->files;
	size_t nfiles = k->nfiles;
	char lock[32] = { 0 };
	if (q->haveClipDataId)
	{
		(void)snprintf(lock, sizeof(lock), " of lock %" PRIu32, q->clipDataId);
		nfiles = 0;
		for (size_t i = 0; i < k->nlocked; i++)
			if (k->locked[i].id == q->clipDataId)
			{
				files = k->locked[i].files;
				nfiles = k->locked[i].nfiles;
			}
	}
	const BOOL ok = q->listIndex < nfiles;
	const rtFile f = ok ? files[q->listIndex] : (rtFile){ 0 };
	const BOOL corrupt = k->corrupt;
	const UINT32 delay = k->delay_ms;
	LeaveCriticalSection(&k->lock);
	const UINT64 at = ((UINT64)q->nPositionHigh << 32) | q->nPositionLow;
	if (!ok)
	{
		r.common.msgFlags = CB_RESPONSE_FAIL;
		rt_say("connection %u: clip client reads file %" PRIu32 "%s: no such file", k->c->id,
		       q->listIndex, lock);
		return ctx->ServerFileContentsResponse(ctx, &r);
	}
	if (q->dwFlags & FILECONTENTS_SIZE)
	{
		for (size_t i = 0; i < 8; i++)
			size8[i] = (BYTE)(f.size >> (8 * i));
		r.common.msgFlags = CB_RESPONSE_OK;
		r.cbRequested = 8;
		r.requestedData = size8;
		rt_say("connection %u: clip client reads file %" PRIu32 " size%s: %" PRIu64, k->c->id,
		       q->listIndex, lock, f.size);
		return ctx->ServerFileContentsResponse(ctx, &r);
	}
	UINT64 n = at < f.size ? f.size - at : 0;
	if (n > q->cbRequested)
		n = q->cbRequested;
	if (at + n > (f.content < 2 ? SERVE_MAX : FILE_MAX))
	{
		r.common.msgFlags = CB_RESPONSE_FAIL;
		rt_say("connection %u: clip client reads file %" PRIu32 " range at=%" PRIu64
		       " len=%" PRIu32 ": refused (past %llu MB)",
		       k->c->id, q->listIndex, at, q->cbRequested, SERVE_MAX >> 20);
		return ctx->ServerFileContentsResponse(ctx, &r);
	}
	if (delay)
	{
		rt_say("connection %u: clip waits before file %" PRIu32 " at=%" PRIu64
		       ": waiting %" PRIu32 " ms first",
		       k->c->id, q->listIndex, at, delay);
		if (WaitForSingleObject(k->stopping, delay) == WAIT_OBJECT_0)
		{
			rt_say("connection %u: clip: the wait ends, the connection goes", k->c->id);
			return CHANNEL_RC_OK;
		}
	}
	BYTE* range = malloc(n ? (size_t)n : 1);
	if (!range)
		return CHANNEL_RC_NO_MEMORY;
	for (UINT64 i = 0; i < n; i++)
		range[i] = content_byte(f.content, at + i);
	if (corrupt && n && at == 0)
		range[0] ^= 0x01;
	r.common.msgFlags = CB_RESPONSE_OK;
	r.cbRequested = (UINT32)n;
	r.requestedData = range;
	const UINT rc = ctx->ServerFileContentsResponse(ctx, &r);
	rt_say("connection %u: clip client reads file %" PRIu32 " range at=%" PRIu64 " len=%" PRIu32
	       "%s: sent %" PRIu64,
	       k->c->id, q->listIndex, at, q->cbRequested, lock, n);
	free(range);
	return rc;
}

/* The request for the next part of the client's file being read (under the lock). */
static CLIPRDR_FILE_CONTENTS_REQUEST next_read(rtClip* k)
{
	CLIPRDR_FILE_CONTENTS_REQUEST q = { 0 };
	q.common.msgType = CB_FILECONTENTS_REQUEST;
	q.streamId = k->read_stream = ++k->next_stream;
	q.listIndex = k->read_index;
	q.haveClipDataId = k->read_lock != 0;
	q.clipDataId = k->read_lock;
	if (!k->read_sized)
	{
		q.dwFlags = FILECONTENTS_SIZE;
		q.cbRequested = 8;
		return q;
	}
	const UINT64 left = k->read_size - k->read_at;
	q.dwFlags = FILECONTENTS_RANGE;
	q.nPositionLow = (UINT32)k->read_at;
	q.nPositionHigh = (UINT32)(k->read_at >> 32);
	q.cbRequested = left < READ_CHUNK ? (UINT32)left : READ_CHUNK;
	return q;
}

/* The read is over: whole (`how` NULL), else why not (under the lock). */
static void end_read(rtClip* k, const char* how)
{
	BYTE d[WINPR_SHA256_DIGEST_LENGTH] = { 0 };
	char sha[65] = { 0 };
	const char* name = k->read_name;
	if (!how && winpr_Digest_Final(k->read_digest, d, sizeof(d)))
		for (size_t i = 0; i < sizeof(d); i++)
			(void)snprintf(sha + 2 * i, 3, "%02x", d[i]);
	if (how)
		rt_say("connection %u: clip file %" PRIu32 " \"%s\": %s at %" PRIu64 " of %" PRIu64,
		       k->c->id, k->read_index, name, how, k->read_at, k->read_size);
	else
		rt_say("connection %u: clip file %" PRIu32 " \"%s\": %" PRIu64 " bytes sha256=%s",
		       k->c->id, k->read_index, name, k->read_at, sha);
	winpr_Digest_Free(k->read_digest);
	k->read_digest = NULL;
	k->reading = k->waits = FALSE;
}

/* The client's answer to our read. */
static UINT on_client_contents(CliprdrServerContext* ctx, const CLIPRDR_FILE_CONTENTS_RESPONSE* r)
{
	rtClip* k = ctx->custom;
	CLIPRDR_FILE_CONTENTS_REQUEST q = { 0 };
	BOOL more = FALSE;
	EnterCriticalSection(&k->lock);
	if (!k->reading || r->streamId != k->read_stream)
	{
		LeaveCriticalSection(&k->lock);
		rt_say("connection %u: clip file contents for stream %" PRIu32 ": not asked for", k->c->id,
		       r->streamId);
		return CHANNEL_RC_OK;
	}
	if (!(r->common.msgFlags & CB_RESPONSE_OK))
		end_read(k, "failed");
	else if (!k->read_sized)
	{
		if (r->cbRequested < 8 || !r->requestedData)
			end_read(k, "a size of the wrong length");
		else
		{
			UINT64 size = 0;
			for (size_t i = 0; i < 8; i++)
				size |= (UINT64)r->requestedData[i] << (8 * i);
			k->read_size = size;
			k->read_sized = TRUE;
			rt_say("connection %u: clip file %" PRIu32 " size: %" PRIu64, k->c->id,
			       k->read_index, size);
			if (size > READ_MAX)
				end_read(k, "too big to read here");
			else if (size == 0)
				end_read(k, NULL);
			else
				more = TRUE;
		}
	}
	else if (r->cbRequested == 0 || !r->requestedData ||
	         r->cbRequested > k->read_size - k->read_at)
		end_read(k, "a range of the wrong length");
	else
	{
		BYTE* d = copy_of(r->requestedData, r->cbRequested);
		if (d && k->corrupt && k->read_at == 0)
			d[0] ^= 0x01;
		if (!d || !winpr_Digest_Update(k->read_digest, d, r->cbRequested))
			end_read(k, "no digest");
		else
		{
			k->read_at += r->cbRequested;
			if (k->read_at >= k->read_size)
				end_read(k, NULL);
			else
				more = TRUE;
		}
		free(d);
	}
	if (more && k->paused)
	{
		k->waits = TRUE;
		rt_say("connection %u: clip file %" PRIu32 " waits at %" PRIu64, k->c->id, k->read_index,
		       k->read_at);
		more = FALSE;
	}
	if (more)
		q = next_read(k);
	/* The last read of files that aren't on the client's clipboard any more. */
	const UINT32 done = !k->reading && k->read_lock != k->their_lock ? k->read_lock : 0;
	LeaveCriticalSection(&k->lock);
	return more ? ctx->ServerFileContentsRequest(ctx, &q) : unlock_theirs(k, done);
}

/* ---- The module ---------------------------------------------------------------------- */

static BOOL clip_init(rtPeerContext* c)
{
	rtClip* k = calloc(1, sizeof(*k));
	if (!k)
		return FALSE;
	k->c = c;
	k->stopping = CreateEvent(NULL, TRUE, FALSE, NULL);
	if (!k->stopping)
	{
		free(k);
		return FALSE;
	}
	InitializeCriticalSection(&k->lock);
	c->m[RT_CLIP] = k;
	return TRUE;
}

/* The client joined cliprdr: start it (its own thread sends the capabilities and Monitor
 * Ready, then calls the handlers above). */
static BOOL clip_post_connect(rtPeerContext* c)
{
	rtClip* k = clip_of(c);
	if (!k || k->ctx)
		return TRUE;
	if (!WTSVirtualChannelManagerIsChannelJoined(c->vcm, CLIPRDR_SVC_CHANNEL_NAME))
	{
		rt_say("connection %u: clip not joined", c->id);
		return TRUE;
	}
	CliprdrServerContext* ctx = cliprdr_server_context_new(c->vcm);
	if (!ctx)
		return FALSE;
	ctx->custom = k;
	ctx->rdpcontext = &c->_p;
	ctx->useLongFormatNames = TRUE;
	ctx->streamFileClipEnabled = TRUE;
	ctx->fileClipNoFilePaths = TRUE;
	ctx->hasHugeFileSupport = TRUE;
	ctx->canLockClipData = g_locks;
	ctx->ClientCapabilities = on_client_caps;
	ctx->TempDirectory = on_temp_dir;
	ctx->ClientFormatList = on_client_list;
	ctx->ClientFormatListResponse = on_client_list_response;
	ctx->ClientLockClipboardData = on_lock;
	ctx->ClientUnlockClipboardData = on_unlock;
	ctx->ClientFormatDataRequest = on_client_data_request;
	ctx->ClientFormatDataResponse = on_client_data;
	ctx->ClientFileContentsRequest = on_client_contents_request;
	ctx->ClientFileContentsResponse = on_client_contents;
	k->ctx = ctx;
	const UINT rc = ctx->Start(ctx);
	if (rc != CHANNEL_RC_OK)
	{
		rt_say("connection %u: clip channel didn't start (%" PRIu32 ")", c->id, rc);
		return FALSE;
	}
	k->started = TRUE;
	rt_say("connection %u: clip channel open: capabilities and monitor ready sent", c->id);
	return TRUE;
}

/* "clip get FORMAT": its id, from a number, a name of the client's last list, or text or
 * dib; 0 for none. */
static UINT32 format_named(rtClip* k, const char* s)
{
	if (strcmp(s, "text") == 0)
		return CF_UNICODE_ID;
	if (strcmp(s, "dib") == 0)
		return CF_DIB_ID;
	if (!s[0])
		return 0;
	if (s[0] >= '0' && s[0] <= '9')
	{
		char* end = NULL;
		errno = 0;
		const unsigned long long v = strtoull(s, &end, 0);
		if (end && *end == '\0' && errno == 0 && v <= UINT32_MAX)
			return (UINT32)v;
		return 0;
	}
	UINT32 id = 0;
	EnterCriticalSection(&k->lock);
	for (size_t i = 0; i < k->ntheirs && !id; i++)
		if (strcmp(k->their_names[i], s) == 0)
			id = k->theirs[i];
	LeaveCriticalSection(&k->lock);
	return id;
}

static BOOL on_off(const char* v, BOOL* flag)
{
	if (strcmp(v, "on") == 0)
		*flag = TRUE;
	else if (strcmp(v, "off") == 0)
		*flag = FALSE;
	else
		return FALSE;
	return TRUE;
}

static BOOL clip_command(rtPeerContext* c, const char* line)
{
	rtClip* k = clip_of(c);
	const char* args = line + strcspn(line, " ");
	args += strspn(args, " ");
	char word[32] = { 0 };
	const size_t wl = strcspn(args, " ");
	(void)snprintf(word, sizeof(word), "%.*s", (int)(wl < sizeof(word) ? wl : sizeof(word) - 1),
	               args);
	const char* rest = args + wl;
	rest += strspn(rest, " ");
	if (!k || !k->started)
	{
		rt_say("connection %u: clip: no channel (\"%s\")", c->id, line);
		return TRUE;
	}
	if (strcmp(word, "text") == 0 || strcmp(word, "offer") == 0)
	{
		BOOL ok = TRUE;
		EnterCriticalSection(&k->lock);
		forget_ours(k);
		if (word[0] == 't')
		{
			size_t len = 0;
			BYTE* d = utf16_of(rest, &len);
			ok = hold(k, CF_UNICODE_ID, NULL, d, len, 0);
		}
		else
		{
			char kinds[RT_COMMAND_MAX] = { 0 };
			(void)snprintf(kinds, sizeof(kinds), "%s", rest);
			char* save = NULL;
			for (char* t = strtok_r(kinds, " ", &save); t && ok; t = strtok_r(NULL, " ", &save))
				ok = strcmp(t, "none") == 0 || offer_kind(k, t);
		}
		if (!ok)
			forget_ours(k);
		const UINT rc = ok ? send_list(k) : CHANNEL_RC_OK;
		const size_t n = k->nours;
		LeaveCriticalSection(&k->lock);
		if (!ok)
			rt_say("connection %u: clip: can't offer \"%s\"", c->id, rest);
		else
			rt_say("connection %u: clip offered %zu formats (%s)%s", c->id, n,
			       word[0] == 't' ? "text" : rest, rc == CHANNEL_RC_OK ? "" : ": send failed");
		return TRUE;
	}
	if (strcmp(word, "get") == 0)
	{
		const UINT32 id = format_named(k, rest);
		if (!id)
		{
			rt_say("connection %u: clip: no format \"%s\" in the client's list", c->id, rest);
			return TRUE;
		}
		CLIPRDR_FORMAT_DATA_REQUEST q = { 0 };
		q.common.msgType = CB_FORMAT_DATA_REQUEST;
		q.requestedFormatId = id;
		EnterCriticalSection(&k->lock);
		k->requested = id;
		LeaveCriticalSection(&k->lock);
		const UINT rc = k->ctx->ServerFormatDataRequest(k->ctx, &q);
		rt_say("connection %u: clip asked for 0x%" PRIx32 "%s", c->id, id,
		       rc == CHANNEL_RC_OK ? "" : ": send failed");
		return TRUE;
	}
	if (strcmp(word, "read") == 0 && strcmp(rest, "cancel") == 0)
	{
		EnterCriticalSection(&k->lock);
		const BOOL was = k->reading;
		if (was)
			end_read(k, "cancelled");
		LeaveCriticalSection(&k->lock);
		rt_say("connection %u: clip read %s", c->id, was ? "cancelled" : "cancel: none under way");
		return TRUE;
	}
	if (strcmp(word, "read") == 0)
	{
		char* end = NULL;
		WINPR_DIGEST_CTX* digest = NULL;
		const unsigned long i = strtoul(rest, &end, 10);
		CLIPRDR_FILE_CONTENTS_REQUEST q = { 0 };
		const char* why = NULL;
		EnterCriticalSection(&k->lock);
		if (!end || *end || end == rest || i >= k->ntheir_files)
			why = "no such file in the client's list";
		else if (k->reading)
			why = "a read is under way";
		else if (!(digest = winpr_Digest_New()) || !winpr_Digest_Init(digest, WINPR_MD_SHA256))
		{
			winpr_Digest_Free(digest);
			why = "no digest";
		}
		else
		{
			winpr_Digest_Free(k->read_digest);
			k->read_digest = digest;
			k->reading = TRUE;
			k->read_index = (UINT32)i;
			k->read_lock = k->their_lock;
			name_of(k->their_files[i].cFileName, k->read_name, sizeof(k->read_name));
			k->read_size = k->read_at = 0;
			k->read_sized = FALSE;
			q = next_read(k);
		}
		LeaveCriticalSection(&k->lock);
		if (why)
		{
			rt_say("connection %u: clip: can't read \"%s\": %s", c->id, rest, why);
			return TRUE;
		}
		rt_say("connection %u: clip reading file %lu", c->id, i);
		if (k->ctx->ServerFileContentsRequest(k->ctx, &q) != CHANNEL_RC_OK)
			rt_say("connection %u: clip: the read's request wasn't sent", c->id);
		return TRUE;
	}
	if (strcmp(word, "withhold") == 0 || strcmp(word, "corrupt") == 0)
	{
		BOOL v = FALSE;
		const BOOL ok = on_off(rest, &v);
		EnterCriticalSection(&k->lock);
		if (ok)
			*(word[0] == 'w' ? &k->withhold : &k->corrupt) = v;
		LeaveCriticalSection(&k->lock);
		if (ok)
			rt_say("connection %u: clip %s %s", c->id, word, v ? "on" : "off");
		else
			rt_say("connection %u: clip: \"%s\" wants on or off", c->id, word);
		return TRUE;
	}
	if (strcmp(word, "pause") == 0)
	{
		BOOL v = FALSE;
		CLIPRDR_FILE_CONTENTS_REQUEST q = { 0 };
		if (!on_off(rest, &v))
		{
			rt_say("connection %u: clip: \"pause\" wants on or off", c->id);
			return TRUE;
		}
		EnterCriticalSection(&k->lock);
		k->paused = v;
		const BOOL go = !v && k->waits;
		if (go)
		{
			k->waits = FALSE;
			q = next_read(k);
		}
		LeaveCriticalSection(&k->lock);
		rt_say("connection %u: clip pause %s", c->id, v ? "on" : "off");
		if (go && k->ctx->ServerFileContentsRequest(k->ctx, &q) != CHANNEL_RC_OK)
			rt_say("connection %u: clip: the read's request wasn't sent", c->id);
		return TRUE;
	}
	if (strcmp(word, "delay") == 0)
	{
		char* end = NULL;
		const unsigned long ms = strtoul(rest, &end, 10);
		if (!end || *end || end == rest || ms > 60000)
		{
			rt_say("connection %u: clip: \"delay\" wants milliseconds (60000 at most)", c->id);
			return TRUE;
		}
		EnterCriticalSection(&k->lock);
		k->delay_ms = (UINT32)ms;
		LeaveCriticalSection(&k->lock);
		rt_say("connection %u: clip delay %lu ms", c->id, ms);
		return TRUE;
	}
	rt_say("connection %u: clip: unknown command \"%s\"", c->id, line);
	return TRUE;
}

static void clip_free(rtPeerContext* c)
{
	rtClip* k = clip_of(c);
	if (!k)
		return;
	(void)SetEvent(k->stopping);
	if (k->ctx)
	{
		if (k->started)
			(void)k->ctx->Stop(k->ctx);
		cliprdr_server_context_free(k->ctx);
	}
	forget_ours(k);
	free(k->their_files);
	winpr_Digest_Free(k->read_digest);
	(void)CloseHandle(k->stopping);
	DeleteCriticalSection(&k->lock);
	free(k);
	c->m[RT_CLIP] = NULL;
}

static BOOL clip_option(const char* a)
{
	if (strcmp(a, "--clip-locks") != 0)
		return FALSE;
	g_locks = TRUE;
	return TRUE;
}

const rtModule rt_clip_module = {
	.name = "clip",
	.words = "clip",
	.option = clip_option,
	.init = clip_init,
	.post_connect = clip_post_connect,
	.command = clip_command,
	.free = clip_free,
};
