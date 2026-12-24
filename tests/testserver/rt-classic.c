/**
 * rt-server's module for classic drawing (rt-server.h): the desktop in bitmap updates
 * (MS-RDPBCGR TS_UPDATE_BITMAP, update->BitmapUpdate) instead of surface bits, as a
 * server without the graphics pipeline draws, and a picture that moves on its own
 * (scripts/classic-smoke.sh). Licensed as rt-server.c (Apache-2.0).
 *
 * How rt_draw draws the desktop, for every connection (--draw=) or one (the command):
 *   surface      rt-server.c's own: 0xA0 grey in RemoteFX or NSCodec surface bits (the
 *                default)
 *   planar       64x64 tiles, each planar-compressed (FreeRDP's encoder: RLE, no alpha)
 *                at 32 bpp
 *   interleaved  the same tiles interleaved-RLE at the session's colour depth (15, 16 or
 *                24 bits; 24 when the session has 32, which interleaved can't carry)
 * Several tiles go in one update, up to 32 KB of them. Classic drawing draws a pattern
 * of known pixels (tests/smoke/classic.py reads it): on a W x H desktop, a 1-pixel green
 * frame (0, 255, 0) at its edges, and at (x, y) inside
 *   red = (x + W) % 256, green = (y + H) % 256, blue = 128 + (x / 256 + 3 * (y / 256)) % 128
 * so that each pixel tells where it is and on which desktop size it was drawn (a picture
 * left over from before a resize doesn't pass for the new one). The frame's bottom line
 * is black where x % 4 is 3 (green elsewhere), to stay clear of two bugs of FreeRDP's
 * interleaved encoder (3.33, codec/bitmap.c): at 24 bpp, a bitmap's first line (a tile's
 * bottom row) that starts with a run of one colour comes out with its first pixel taken
 * from the encoder's scratch; and at 16 and 24 bpp, a two-colour run (bicolor) after an
 * odd number of other pixels comes out with its two colours swapped. Runs of three are
 * too short for either. Tiles at the right and bottom edges are as wide and high as what
 * is left, rounded up to 4 (FreeRDP's encoders want it; the client clips them to the
 * desktop).
 *
 * The animation ("animate on"): a box of the desktop at (64, 64), 512x256 unless told (less where
 * the desktop is smaller), drawn again whole, as a video plays, FPS times a second, from
 * a thread of its own that wakes the connection's loop (rt_wake) when a frame is due:
 * the pattern, with over it a frame counter in its top 32 rows (16 cells of 32x32, the
 * frame number's bits from the highest: white for 1, black for 0; the pattern beside them
 * in a wider box) and a magenta bar
 * (255, 0, 255) 16 pixels wide under it, 16 pixels further right each frame. In planar
 * (also when drawing surface bits), else interleaved. It goes on whatever the client
 * says with Suppress Output (rt-server only logs that), as a server that ignores it does.
 *
 * Options:
 *   --draw=surface|planar|interleaved   (surface)
 *   --animate[=FPS]                     every connection animates once shown (25 fps)
 *   --draw-break=skip                   broken on purpose, for the smoke script's controls:
 *                                       each whole desktop drawn classic leaves out its
 *                                       last tile (bottom right), which keeps what it
 *                                       showed before (after a resize, stale or black)
 * Commands ("draw ..." and "animate ...", for the next signed-in connection or @N's), each
 * answered with a line "connection N: ...":
 *   draw surface|planar|interleaved   that way from now on, the whole desktop now:
 *                                     "draw planar: 1024x768, 192 tiles in 9 updates,
 *                                     123456 bytes, 32 bpp"
 *   draw past                         one planar bitmap 64 pixels wider than the desktop
 *                                     (rounded up to 4) and 8 high, at 0,0, flat red
 *                                     (200, 40, 40), which a client refuses: "draw past:
 *                                     a 1088x8 planar bitmap at 0,0 sent (the desktop
 *                                     1024x768)"
 *   animate on [FPS [WxH]]            "animate on: 25 fps, 512x256": FPS 1 to 60, the
 *                                     box 512 to 4096 wide, 33 to 4096 high (the last
 *                                     size, else 512x256)
 *   animate off                       the box drawn as the pattern again, then "animate
 *                                     off after F frames (L late)": late, the frames
 *                                     drawn more than a period after their time (the
 *                                     loop was busy)
 *   animate status                    "animate: frame F, on|off"
 * Every 10 s while animating: "connection N: animate: frame F".
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <winpr/synch.h>
#include <winpr/sysinfo.h>
#include <winpr/thread.h>
#include <winpr/interlocked.h>
#include <freerdp/freerdp.h>
#include <freerdp/update.h>
#include <freerdp/peer.h>
#include <freerdp/codec/color.h>
#include <freerdp/codec/planar.h>
#include <freerdp/codec/interleaved.h>

#include "rt-server.h"

#define TILE 64
#define UPDATE_BYTES 32768
#define BOX_X 64
#define BOX_Y 64
#define BOX_W 512
#define BOX_H 256
#define CELL 32
#define BAR 16

enum draw
{
	DRAW_SURFACE,
	DRAW_PLANAR,
	DRAW_INTERLEAVED
};

static const char* const draw_names[] = { "surface", "planar", "interleaved" };

/* Set by --draw= and --animate. */
static enum draw default_draw = DRAW_SURFACE;
static UINT32 default_fps;
/* Set by --draw-break=skip. */
static BOOL break_skip;

typedef struct
{
	rtPeerContext* c;
	enum draw draw;
	BITMAP_PLANAR_CONTEXT* planar;
	BITMAP_INTERLEAVED_CONTEXT* interleaved;
	/* The animation: its thread wakes the loop every period; poll draws when due. */
	HANDLE thread;
	HANDLE stop;          /* manual reset: the thread ends */
	volatile LONG period; /* ms, 0 when off: read by the thread */
	BOOL animating;
	UINT64 due;  /* GetTickCount64() of the next frame */
	UINT64 said; /* of the last "animate: frame" line */
	UINT32 frame, late;
	UINT32 box_w, box_h; /* the animated box (BOX_W x BOX_H unless told) */
} rtClassic;

static rtClassic* of(rtPeerContext* c)
{
	return (rtClassic*)c->m[RT_CLASSIC];
}

static UINT32 round4(UINT32 v)
{
	return (v + 3) & ~3u;
}

static BOOL parse_draw(const char* s, enum draw* d)
{
	for (size_t i = 0; i < ARRAYSIZE(draw_names); i++)
		if (strcmp(s, draw_names[i]) == 0)
		{
			*d = (enum draw)i;
			return TRUE;
		}
	return FALSE;
}

static BOOL classic_option(const char* arg)
{
	if (strncmp(arg, "--draw=", 7) == 0)
	{
		if (!parse_draw(arg + 7, &default_draw))
		{
			(void)fprintf(stderr, "rt-server: --draw= takes surface, planar or interleaved\n");
			exit(2);
		}
		return TRUE;
	}
	if (strcmp(arg, "--draw-break=skip") == 0)
	{
		break_skip = TRUE;
		return TRUE;
	}
	if (strcmp(arg, "--animate") == 0)
	{
		default_fps = 25;
		return TRUE;
	}
	if (strncmp(arg, "--animate=", 10) == 0)
	{
		const long fps = strtol(arg + 10, NULL, 10);
		if (fps < 1 || fps > 60)
		{
			(void)fprintf(stderr, "rt-server: --animate= takes 1 to 60 frames a second\n");
			exit(2);
		}
		default_fps = (UINT32)fps;
		return TRUE;
	}
	return FALSE;
}

static void put(BYTE* p, BYTE r, BYTE g, BYTE b)
{
	p[0] = b, p[1] = g, p[2] = r, p[3] = 0xFF;
}

/* The pattern's pixel at (x, y) of a W x H desktop, BGRX. */
static void pattern(BYTE* p, UINT32 x, UINT32 y, UINT32 w, UINT32 h)
{
	if (x == 0 || y == 0 || x == w - 1 || (y == h - 1 && x % 4 != 3))
		put(p, 0x00, 0xFF, 0x00);
	else if (y == h - 1)
		put(p, 0x00, 0x00, 0x00);
	else
		put(p, (BYTE)((x + w) & 0xFF), (BYTE)((y + h) & 0xFF),
		    (BYTE)(0x80 | (((x >> 8) + 3 * (y >> 8)) & 0x7F)));
}

/* The animation's own pixel at (x, y) of the box, for frame F, over the pattern: the
 * counter's cells, then the bar. FALSE: the pattern's. */
static BOOL animated(BYTE* p, UINT32 x, UINT32 y, UINT32 frame, UINT32 bw, UINT32 bh)
{
	if (x < BOX_X || y < BOX_Y || x >= BOX_X + bw || y >= BOX_Y + bh)
		return FALSE;
	const UINT32 bx = x - BOX_X, by = y - BOX_Y;
	if (by < CELL)
	{
		/* 16 cells, however wide the box: beside them the pattern. */
		if (bx >= 16 * CELL)
			return FALSE;
		const BYTE v = ((frame >> (15 - bx / CELL)) & 1) ? 0xFF : 0x00;
		put(p, v, v, v);
		return TRUE;
	}
	const UINT32 bar = (frame * BAR) % bw;
	if (bx >= bar && bx < bar + BAR)
	{
		put(p, 0xFF, 0x00, 0xFF);
		return TRUE;
	}
	return FALSE;
}

/* The pixels of the rectangle (x0, y0) cw x ch of a W x H desktop, into a buffer of its
 * own (BGRX, cw * 4 bytes a row); frame < 0: no animation. Past the desktop (the
 * rounding up to 4): black. */
static BYTE* render(UINT32 x0, UINT32 y0, UINT32 cw, UINT32 ch, UINT32 w, UINT32 h, INT64 frame,
                    UINT32 bw, UINT32 bh)
{
	BYTE* buf = malloc((size_t)cw * ch * 4);
	if (!buf)
		return NULL;
	for (UINT32 j = 0; j < ch; j++)
		for (UINT32 i = 0; i < cw; i++)
		{
			BYTE* p = buf + ((size_t)j * cw + i) * 4;
			const UINT32 x = x0 + i, y = y0 + j;
			if (x >= w || y >= h)
				put(p, 0, 0, 0);
			else if (frame < 0 || !animated(p, x, y, (UINT32)frame, bw, bh))
				pattern(p, x, y, w, h);
		}
	return buf;
}

/* The session's colour depth for interleaved: 15, 16 or 24. */
static UINT32 interleaved_bpp(rtPeerContext* c)
{
	const UINT32 d = freerdp_settings_get_uint32(c->_p.settings, FreeRDP_ColorDepth);
	return (d == 15 || d == 16 || d == 24) ? d : 24;
}

typedef struct
{
	UINT32 tiles, updates, bytes, bpp;
	BOOL skip_last;
} sent;

/* The rectangle (x0, y0) cw x ch of the desktop (cw and ch multiples of 4), whose pixels
 * are `buf` (cw * 4 bytes a row), in 64x64 tiles, in bitmap updates of up to 32 KB. */
static BOOL send_tiles(rtClassic* k, BOOL use_planar, const BYTE* buf, UINT32 x0, UINT32 y0,
                       UINT32 cw, UINT32 ch, sent* out)
{
	rdpUpdate* update = k->c->_p.update;
	const UINT32 cols = (cw + TILE - 1) / TILE, rows = (ch + TILE - 1) / TILE;
	const UINT32 n = cols * rows;
	const UINT32 bpp = use_planar ? 32 : interleaved_bpp(k->c);
	const UINT32 bytes_pp = (bpp + 7) / 8;
	BITMAP_DATA* rects = calloc(n, sizeof(*rects));
	BYTE* data = malloc((size_t)n * TILE * TILE * 4 + 64);
	BOOL ok = rects && data;
	UINT32 at = 0, first = 0, bytes = 0;
	size_t used = 0;
	out->bpp = bpp;
	for (UINT32 r = 0; ok && r < rows; r++)
		for (UINT32 col = 0; ok && col < cols; col++)
		{
			/* --draw-break=skip: a whole desktop's last tile left out (the controls). */
			if (out->skip_last && r == rows - 1 && col == cols - 1)
				continue;
			BITMAP_DATA* b = &rects[at];
			const UINT32 tx = col * TILE, ty = r * TILE;
			b->width = MIN(TILE, cw - tx);
			b->height = MIN(TILE, ch - ty);
			b->destLeft = x0 + tx;
			b->destTop = y0 + ty;
			b->destRight = b->destLeft + b->width - 1;
			b->destBottom = b->destTop + b->height - 1;
			b->bitsPerPixel = bpp;
			b->compressed = TRUE;
			b->cbScanWidth = b->width * bytes_pp;
			b->cbUncompressedSize = b->width * b->height * bytes_pp;
			BYTE* dst = data + used;
			UINT32 size = TILE * TILE * 4;
			if (use_planar)
				ok = freerdp_bitmap_compress_planar(k->planar, buf + ((size_t)ty * cw + tx) * 4,
				                                    PIXEL_FORMAT_BGRX32, b->width, b->height,
				                                    cw * 4, dst, &size) != NULL;
			else
				ok = interleaved_compress(k->interleaved, dst, &size, b->width, b->height, buf,
				                          PIXEL_FORMAT_BGRX32, cw * 4, tx, ty, NULL, bpp);
			if (!ok)
			{
				rt_say("connection %u: classic: compressing a %" PRIu32 "x%" PRIu32 " tile failed",
				       k->c->id, b->width, b->height);
				break;
			}
			b->bitmapDataStream = dst;
			b->bitmapLength = size;
			b->cbCompMainBodySize = size;
			used += size;
			/* The tiles so far, once this one would take the update past 32 KB. */
			if (at > first && bytes + size > UPDATE_BYTES)
			{
				BITMAP_UPDATE u = { .number = at - first, .rectangles = &rects[first] };
				ok = update->BitmapUpdate(update->context, &u);
				out->updates++;
				first = at;
				bytes = 0;
			}
			bytes += size;
			at++;
		}
	if (ok && at > first)
	{
		BITMAP_UPDATE u = { .number = at - first, .rectangles = &rects[first] };
		ok = update->BitmapUpdate(update->context, &u);
		out->updates++;
	}
	out->tiles += at;
	out->bytes += (UINT32)used;
	free(rects);
	free(data);
	return ok;
}

static BOOL classic_ready(rtClassic* k)
{
	if (!k->planar && !(k->planar = freerdp_bitmap_planar_context_new(
	                        PLANAR_FORMAT_HEADER_NA | PLANAR_FORMAT_HEADER_RLE, TILE, TILE)))
		return FALSE;
	if (!k->interleaved && !(k->interleaved = bitmap_interleaved_context_new(TRUE)))
		return FALSE;
	return TRUE;
}

/* The rectangle (x0, y0) w x h of the desktop (x0 and y0 on the tiles' grid), classic. */
static BOOL draw_rect(rtClassic* k, BOOL use_planar, UINT32 x0, UINT32 y0, UINT32 w, UINT32 h,
                      INT64 frame, sent* out)
{
	rdpSettings* s = k->c->_p.settings;
	const UINT32 dw = freerdp_settings_get_uint32(s, FreeRDP_DesktopWidth);
	const UINT32 dh = freerdp_settings_get_uint32(s, FreeRDP_DesktopHeight);
	if (x0 >= dw || y0 >= dh)
		return TRUE;
	const UINT32 cw = round4(MIN(w, dw - x0)), ch = round4(MIN(h, dh - y0));
	BYTE* buf = render(x0, y0, cw, ch, dw, dh, frame, k->box_w, k->box_h);
	if (!buf || !classic_ready(k))
	{
		free(buf);
		return FALSE;
	}
	const BOOL ok = send_tiles(k, use_planar, buf, x0, y0, cw, ch, out);
	free(buf);
	return ok;
}

BOOL rt_classic_on(rtPeerContext* c)
{
	const rtClassic* k = of(c);
	return k && k->draw != DRAW_SURFACE;
}

BOOL rt_classic_draw(rtPeerContext* c)
{
	rtClassic* k = of(c);
	rdpSettings* s = c->_p.settings;
	sent out = { .skip_last = break_skip };
	const UINT32 w = freerdp_settings_get_uint32(s, FreeRDP_DesktopWidth);
	const UINT32 h = freerdp_settings_get_uint32(s, FreeRDP_DesktopHeight);
	const BOOL ok = draw_rect(k, k->draw == DRAW_PLANAR, 0, 0, w, h,
	                          k->animating ? (INT64)k->frame : -1, &out);
	rt_say("connection %u: draw %s: %" PRIu32 "x%" PRIu32 ", %" PRIu32 " tiles in %" PRIu32
	       " updates, %" PRIu32 " bytes, %" PRIu32 " bpp%s",
	       c->id, draw_names[k->draw], w, h, out.tiles, out.updates, out.bytes, out.bpp,
	       ok ? "" : ": sending failed");
	return ok;
}

/* One planar bitmap wider than the desktop (rounded up to 4) by 64 pixels, at 0,0. */
static void draw_past(rtClassic* k)
{
	rtPeerContext* c = k->c;
	rdpSettings* s = c->_p.settings;
	rdpUpdate* update = c->_p.update;
	const UINT32 dw = freerdp_settings_get_uint32(s, FreeRDP_DesktopWidth);
	const UINT32 dh = freerdp_settings_get_uint32(s, FreeRDP_DesktopHeight);
	const UINT32 w = round4(dw) + TILE, h = 8;
	BYTE* buf = malloc((size_t)w * h * 4);
	BYTE* dst = malloc((size_t)w * h * 4 + 64);
	BITMAP_PLANAR_CONTEXT* p =
	    freerdp_bitmap_planar_context_new(PLANAR_FORMAT_HEADER_NA | PLANAR_FORMAT_HEADER_RLE, w, h);
	UINT32 size = w * h * 4;
	BOOL ok = buf && dst && p;
	if (ok)
	{
		for (UINT32 i = 0; i < w * h; i++)
			put(buf + (size_t)i * 4, 200, 40, 40);
		ok = freerdp_bitmap_compress_planar(p, buf, PIXEL_FORMAT_BGRX32, w, h, w * 4, dst, &size) != NULL;
	}
	if (ok)
	{
		BITMAP_DATA b = { .destLeft = 0,
			              .destTop = 0,
			              .destRight = w - 1,
			              .destBottom = h - 1,
			              .width = w,
			              .height = h,
			              .bitsPerPixel = 32,
			              .compressed = TRUE,
			              .bitmapLength = size,
			              .cbCompMainBodySize = size,
			              .cbScanWidth = w * 4,
			              .cbUncompressedSize = w * h * 4,
			              .bitmapDataStream = dst };
		BITMAP_UPDATE u = { .number = 1, .rectangles = &b };
		ok = update->BitmapUpdate(update->context, &u);
	}
	if (ok)
		rt_say("connection %u: draw past: a %" PRIu32 "x%" PRIu32 " planar bitmap at 0,0 sent "
		       "(the desktop %" PRIu32 "x%" PRIu32 ")",
		       c->id, w, h, dw, dh);
	else
		rt_say("connection %u: draw past: sending failed", c->id);
	freerdp_bitmap_planar_context_free(p);
	free(buf);
	free(dst);
}

static DWORD WINAPI ticker(LPVOID arg)
{
	rtClassic* k = arg;
	for (;;)
	{
		const LONG period = InterlockedCompareExchange(&k->period, 0, 0);
		if (WaitForSingleObject(k->stop, period > 0 ? (DWORD)period : INFINITE) != WAIT_TIMEOUT)
			return 0;
		rt_wake(k->c);
	}
}

/* The animation at FPS (0: off): its thread stopped, then started again at the new pace. */
static void animate(rtClassic* k, UINT32 fps)
{
	if (k->thread)
	{
		(void)SetEvent(k->stop);
		(void)WaitForSingleObject(k->thread, INFINITE);
		(void)CloseHandle(k->thread);
		k->thread = NULL;
		(void)ResetEvent(k->stop);
	}
	k->animating = fps > 0;
	k->due = GetTickCount64();
	k->said = k->due;
	(void)InterlockedExchange(&k->period, fps > 0 ? (LONG)(1000 / fps) : 0);
	if (fps == 0)
		return;
	if (!(k->thread = CreateThread(NULL, 0, ticker, k, 0, NULL)))
	{
		k->animating = FALSE;
		rt_say("connection %u: animate: no thread", k->c->id);
		return;
	}
	rt_wake(k->c);
}

static BOOL classic_init(rtPeerContext* c)
{
	rtClassic* k = calloc(1, sizeof(*k));
	if (!k)
		return FALSE;
	k->c = c;
	k->draw = default_draw;
	k->box_w = BOX_W;
	k->box_h = BOX_H;
	c->m[RT_CLASSIC] = k;
	return (k->stop = CreateEvent(NULL, TRUE, FALSE, NULL)) != NULL;
}

static BOOL classic_activate(rtPeerContext* c)
{
	rtClassic* k = of(c);
	if (default_fps && !k->animating && !k->thread)
	{
		animate(k, default_fps);
		rt_say("connection %u: animate on: %" PRIu32 " fps, %" PRIu32 "x%" PRIu32, c->id,
		       default_fps, k->box_w, k->box_h);
	}
	return TRUE;
}

static BOOL classic_poll(rtPeerContext* c)
{
	rtClassic* k = of(c);
	/* Not between a desktop resize's Deactivate All and the new activation (the peer's own
	 * flag; rt-server.c's stays set): the frame after it draws the box at the new size. */
	if (!k->animating || !c->activated || !c->_p.peer->activated)
		return TRUE;
	const UINT64 now = GetTickCount64();
	if (now < k->due)
		return TRUE;
	const UINT32 period = (UINT32)InterlockedCompareExchange(&k->period, 0, 0);
	if (now >= k->due + period)
	{
		k->late++;
		k->due = now;
	}
	k->due += period;
	k->frame++;
	sent out = { 0 };
	if (!draw_rect(k, k->draw != DRAW_INTERLEAVED, BOX_X, BOX_Y, k->box_w, k->box_h, k->frame, &out))
	{
		rt_say("connection %u: animate: frame %" PRIu32 " failed, stopped", c->id, k->frame);
		animate(k, 0);
		return TRUE;
	}
	if (now - k->said >= 10000)
	{
		k->said = now;
		rt_say("connection %u: animate: frame %" PRIu32, c->id, k->frame);
	}
	return TRUE;
}

static BOOL classic_command(rtPeerContext* c, const char* line)
{
	rtClassic* k = of(c);
	char word[16] = { 0 }, extra[2] = { 0 };
	unsigned fps = 25, bw = k->box_w, bh = k->box_h;
	enum draw d = DRAW_SURFACE;
	if (strcmp(line, "draw past") == 0)
		draw_past(k);
	else if (sscanf(line, "draw %15s %1s", word, extra) == 1 && parse_draw(word, &d))
	{
		k->draw = d;
		if (d == DRAW_SURFACE)
		{
			const BOOL ok = rt_draw(c);
			rt_say("connection %u: draw surface%s", c->id, ok ? "" : ": sending failed");
		}
		else
			(void)rt_classic_draw(c);
	}
	else if (strcmp(line, "animate off") == 0)
	{
		const BOOL was = k->animating;
		animate(k, 0);
		/* The box as the pattern again, where classic drawing drew it. */
		sent out = { 0 };
		if (was && k->draw != DRAW_SURFACE)
			(void)draw_rect(k, k->draw == DRAW_PLANAR, BOX_X, BOX_Y, k->box_w, k->box_h, -1, &out);
		rt_say("connection %u: animate off after %" PRIu32 " frames (%" PRIu32 " late)", c->id,
		       k->frame, k->late);
	}
	else if (strcmp(line, "animate status") == 0)
		rt_say("connection %u: animate: frame %" PRIu32 ", %s", c->id, k->frame,
		       k->animating ? "on" : "off");
	else if (strcmp(line, "animate on") == 0 ||
	         (sscanf(line, "animate on %u %1s", &fps, extra) == 1 && fps >= 1 && fps <= 60) ||
	         (sscanf(line, "animate on %u %ux%u %1s", &fps, &bw, &bh, extra) == 3 && fps >= 1 &&
	          fps <= 60 && bw >= CELL * 16 && bw <= 4096 && bh > CELL && bh <= 4096))
	{
		/* The old box as the pattern again first, when the new one is smaller. */
		sent out = { 0 };
		if (k->animating && k->draw != DRAW_SURFACE && (bw < k->box_w || bh < k->box_h))
			(void)draw_rect(k, k->draw == DRAW_PLANAR, BOX_X, BOX_Y, k->box_w, k->box_h, -1, &out);
		k->box_w = bw;
		k->box_h = bh;
		animate(k, fps);
		rt_say("connection %u: animate on: %u fps, %ux%u", c->id, fps, bw, bh);
	}
	else
		rt_say("connection %u: unknown command \"%s\"", c->id, line);
	return TRUE;
}

static void classic_free(rtPeerContext* c)
{
	rtClassic* k = of(c);
	if (!k)
		return;
	if (k->thread)
	{
		(void)SetEvent(k->stop);
		(void)WaitForSingleObject(k->thread, INFINITE);
		(void)CloseHandle(k->thread);
	}
	if (k->stop)
		(void)CloseHandle(k->stop);
	freerdp_bitmap_planar_context_free(k->planar);
	bitmap_interleaved_context_free(k->interleaved);
	free(k);
	c->m[RT_CLASSIC] = NULL;
}

const rtModule rt_classic_module = {
	.name = "classic",
	.words = "draw animate",
	.option = classic_option,
	.init = classic_init,
	.activate = classic_activate,
	.poll = classic_poll,
	.command = classic_command,
	.free = classic_free,
};
