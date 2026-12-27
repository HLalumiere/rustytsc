/**
 * rt-server's module for the display and the pointer (rt-server.h). Licensed as rt-server.c
 * (Apache-2.0).
 *
 * Display Control (disp, MS-RDPEDISP, a dynamic channel): opened once drdynvc is ready;
 * once the client has opened it too, its capabilities are sent (16 monitors at most):
 *   connection N: display control: open, capabilities sent
 * (or "the client didn't open it": then nothing is sent on it). Each monitor layout the
 * client sends is logged, then the desktop takes the layout's size (the box around its
 * monitors): DesktopWidth and DesktopHeight, then a reactivation (update->DesktopResize),
 * after which rt-server.c draws the desktop again at the new size. Logged:
 *   connection N: layout M monitor(s): WxH at X,Y primary; WxH at X,Y
 *   connection N: resized to WxH          (or "held: not resized", "already WxH")
 * The channel is read here, in the connection's thread, as the mouse cursor channel is:
 * FreeRDP's server side of it (disp_main.c) sends its capabilities whether the client
 * opened the channel or not, and a client that didn't logs an error for them.
 *
 * The pointer, on command: the main channel's pointer updates (PointerNew, PointerColor,
 * PointerCached, PointerSystem), and the mouse cursor channel (MS-RDPEMSC, dynamic),
 * opened as disp is. That channel is our own: FreeRDP's server side of it (3.33,
 * mouse_cursor_main.c) refuses the client's capabilities as the specification writes
 * them (its update type 0 isn't a pointer update's) and ends there. The client's
 * versions are logged and version 1 confirmed:
 *   connection N: mouse cursor channel: the client advertises version(s) 1
 *   connection N: mouse cursor channel: version 1 confirmed
 * (or "the client didn't open it"). Shapes, each 32x32 with its hotspot at 0,0 (its top
 * left corner at the pointer):
 *   new          slot 0, 32 bpp, opaque magenta (255, 0, 255)
 *   color        slot 1, 24 bpp (a Color Pointer update), green (0, 255, 0)
 *   transparent  slot 2, 32 bpp, every pixel fully transparent (hidden, as a web page's
 *                video player hides it)
 *   mono-hidden  slot 3, 1 bpp, the AND mask set and the XOR mask clear (transparent)
 *   channel new  the mouse cursor channel's slot 0, 32 bpp, opaque yellow (255, 255, 0)
 *
 * Its commands (the FIFO's "disp ..." and "cursor ..."), each answered with a line
 * "connection N: ..." once sent (or why not):
 *   disp hold on|off         layouts are logged but not followed (on), or followed again
 *   disp resize WxH          the server resizes the desktop itself
 *   cursor new|color|transparent|mono-hidden   that shape (above)
 *   cursor cached SLOT       a shape sent before, by its slot
 *   cursor hide              the system pointer "null": no pointer
 *   cursor default           the system pointer "default": the client's own arrow
 *   cursor idle              hidden until the client's next pointer motion, then the
 *                            last shape again (as a video player does when the pointer
 *                            rests): "cursor: motion at X,Y: back (cached SLOT)"
 *   cursor watch             from now on each mouse event of the client's in the log, in
 *                            the Sample server's words (tests/smoke/serverlog.py)
 *   cursor channel new|hide|default|cached SLOT   the same on the mouse cursor channel
 *
 * The option --display-grid draws a pattern over the desktop after each activation, in
 * plain pixels (surface bits with no codec: nothing lost): a 1-pixel green frame (0, 255,
 * 0) at its edges and 1-pixel white lines every 100 pixels from its top left corner. A
 * picture shows from it the desktop's size and whether it is shown 1:1.
 */
#include <stdio.h>
#include <string.h>

#include <winpr/wtsapi.h>
#include <freerdp/freerdp.h>
#include <freerdp/constants.h>
#include <freerdp/pointer.h>
#include <freerdp/channels/wtsvc.h>
#include <freerdp/channels/rdpemsc.h>
#include <freerdp/channels/disp.h>

#include "rt-server.h"

#define MAX_MONITORS 16
#define SHAPE 32
#define GRID 100

/* Set by --display-grid. */
static BOOL grid;

typedef struct
{
	rtPeerContext* c;
	/* All of it the connection's thread's: */
	HANDLE dc;                 /* Display Control */
	HANDLE mc;                 /* the mouse cursor channel */
	BOOL dc_tried, mc_tried;   /* opened, or tried to */
	BOOL dc_open, dc_refused;  /* the client opened it (capabilities sent), or didn't */
	BOOL mc_confirmed, mc_refused;
	BOOL hold;
	BOOL idle;         /* hidden until a motion */
	BOOL watch;        /* the mouse events go in the log */
	UINT16 last_slot;  /* the last main-channel shape shown */
	pMouseEvent mouse; /* the handlers there were before ours (or none) */
	pRelMouseEvent rel;
} rtDisplay;

static rtDisplay* of(rtPeerContext* c)
{
	return (rtDisplay*)c->m[RT_DISPLAY];
}

static BOOL display_option(const char* arg)
{
	if (strcmp(arg, "--display-grid") != 0)
		return FALSE;
	grid = TRUE;
	return TRUE;
}

static BOOL show_cursor(rtDisplay* d, UINT16 slot)
{
	POINTER_CACHED_UPDATE cached = { .cacheIndex = slot };
	rdpUpdate* update = d->c->_p.update;
	return update->pointer->PointerCached(update->context, &cached);
}

/* A pointer event from the client (the connection's thread): after "cursor idle", the
 * first motion brings the pointer back. */
static BOOL on_mouse(rdpInput* input, UINT16 flags, UINT16 x, UINT16 y)
{
	rtPeerContext* c = (rtPeerContext*)input->context;
	rtDisplay* d = of(c);
	if (d && d->watch)
		rt_say("connection %u: Client sent a mouse event (flags:0x%04" PRIX16 " pos:%" PRIu16
		       ",%" PRIu16 ")", c->id, flags, x, y);
	if (d && d->idle && (flags & PTR_FLAGS_MOVE))
	{
		d->idle = FALSE;
		rt_say("connection %u: cursor: motion at %u,%u: back (cached %u)", c->id, (unsigned)x,
		       (unsigned)y, (unsigned)d->last_slot);
		if (!show_cursor(d, d->last_slot))
			rt_say("connection %u: cursor cached %u: sending failed", c->id, (unsigned)d->last_slot);
	}
	return (d && d->mouse) ? d->mouse(input, flags, x, y) : TRUE;
}

static BOOL on_rel_mouse(rdpInput* input, UINT16 flags, INT16 dx, INT16 dy)
{
	rtPeerContext* c = (rtPeerContext*)input->context;
	rtDisplay* d = of(c);
	if (d && d->watch)
		rt_say("connection %u: Client sent a relative mouse event (flags:0x%04" PRIX16
		       " pos:%" PRId16 ",%" PRId16 ")", c->id, flags, dx, dy);
	return (d && d->rel) ? d->rel(input, flags, dx, dy) : TRUE;
}

static BOOL display_init(rtPeerContext* c)
{
	rtDisplay* d = calloc(1, sizeof(*d));
	if (!d)
		return FALSE;
	d->c = c;
	c->m[RT_DISPLAY] = d;
	return TRUE;
}

static BOOL display_settings(rtPeerContext* c, rdpSettings* s)
{
	rtDisplay* d = of(c);
	d->mouse = c->_p.input->MouseEvent;
	c->_p.input->MouseEvent = on_mouse;
	d->rel = c->_p.input->RelMouseEvent;
	c->_p.input->RelMouseEvent = on_rel_mouse;
	return freerdp_settings_set_bool(s, FreeRDP_HasRelativeMouseEvent, TRUE);
}

static BOOL display_post_connect(rtPeerContext* c)
{
	rdpSettings* s = c->_p.settings;
	rt_say("connection %u: display: desktop resize %s, pointer cache %" PRIu32
	       ", large pointers %s",
	       c->id, freerdp_settings_get_bool(s, FreeRDP_DesktopResize) ? "yes" : "no",
	       freerdp_settings_get_uint32(s, FreeRDP_PointerCacheSize),
	       freerdp_settings_get_uint32(s, FreeRDP_LargePointerFlag) ? "yes" : "no");
	return TRUE;
}

/* A rectangle of one colour (BGRA), as surface bits with no codec. */
static BOOL fill(rtPeerContext* c, UINT32 x, UINT32 y, UINT32 w, UINT32 h, const BYTE bgra[4])
{
	rdpUpdate* update = c->_p.update;
	BYTE* px = malloc(4ull * w * h);
	if (!px)
		return FALSE;
	for (size_t i = 0; i < (size_t)w * h; i++)
		memcpy(px + 4 * i, bgra, 4);
	SURFACE_BITS_COMMAND cmd = { 0 };
	cmd.cmdType = CMDTYPE_SET_SURFACE_BITS;
	cmd.destLeft = (UINT16)x;
	cmd.destTop = (UINT16)y;
	cmd.destRight = (UINT16)(x + w);
	cmd.destBottom = (UINT16)(y + h);
	cmd.bmp.bpp = 32;
	cmd.bmp.codecID = RDP_CODEC_ID_NONE;
	cmd.bmp.width = (UINT16)w;
	cmd.bmp.height = (UINT16)h;
	cmd.bmp.bitmapDataLength = 4 * w * h;
	cmd.bmp.bitmapData = px;
	const BOOL ok = update->SurfaceBits(update->context, &cmd);
	free(px);
	return ok;
}

/* The frame and the lines, over what rt_draw drew. */
static BOOL draw_grid(rtPeerContext* c)
{
	rdpSettings* s = c->_p.settings;
	rdpUpdate* update = c->_p.update;
	const UINT32 w = freerdp_settings_get_uint32(s, FreeRDP_DesktopWidth);
	const UINT32 h = freerdp_settings_get_uint32(s, FreeRDP_DesktopHeight);
	const BYTE white[4] = { 0xFF, 0xFF, 0xFF, 0xFF };
	const BYTE green[4] = { 0x00, 0xFF, 0x00, 0xFF };
	SURFACE_FRAME_MARKER fm = { .frameAction = SURFACECMD_FRAMEACTION_BEGIN,
		                        .frameId = c->frame_id };
	BOOL ok = update->SurfaceFrameMarker(update->context, &fm);
	for (UINT32 x = GRID; ok && x < w - 1; x += GRID)
		ok = fill(c, x, 1, 1, h - 2, white);
	for (UINT32 y = GRID; ok && y < h - 1; y += GRID)
		ok = fill(c, 1, y, w - 2, 1, white);
	ok = ok && fill(c, 0, 0, w, 1, green) && fill(c, 0, h - 1, w, 1, green) &&
	     fill(c, 0, 0, 1, h, green) && fill(c, w - 1, 0, 1, h, green);
	fm.frameAction = SURFACECMD_FRAMEACTION_END;
	ok = ok && update->SurfaceFrameMarker(update->context, &fm);
	c->frame_id++;
	return ok;
}

static BOOL display_activate(rtPeerContext* c)
{
	if (grid && !draw_grid(c))
		rt_say("connection %u: drawing the grid failed", c->id);
	return TRUE;
}

/* The desktop at W x H: a reactivation, after which rt-server.c draws it again. */
static void resize(rtPeerContext* c, UINT32 w, UINT32 h)
{
	rdpSettings* s = c->_p.settings;
	rdpUpdate* update = c->_p.update;
	if (!freerdp_settings_get_bool(s, FreeRDP_DesktopResize))
	{
		rt_say("connection %u: not resized: the client can't take a desktop resize", c->id);
		return;
	}
	if (w == freerdp_settings_get_uint32(s, FreeRDP_DesktopWidth) &&
	    h == freerdp_settings_get_uint32(s, FreeRDP_DesktopHeight))
	{
		rt_say("connection %u: already %" PRIu32 "x%" PRIu32, c->id, w, h);
		return;
	}
	if (!freerdp_settings_set_uint32(s, FreeRDP_DesktopWidth, w) ||
	    !freerdp_settings_set_uint32(s, FreeRDP_DesktopHeight, h) ||
	    !update->DesktopResize(update->context))
	{
		rt_say("connection %u: resizing to %" PRIu32 "x%" PRIu32 " failed", c->id, w, h);
		return;
	}
	rt_say("connection %u: resized to %" PRIu32 "x%" PRIu32, c->id, w, h);
}

/* A layout from the client: logged, then followed (unless held). */
static void follow(rtDisplay* d, const DISPLAY_CONTROL_MONITOR_LAYOUT* m, UINT32 n)
{
	char line[900] = { 0 };
	INT64 x0 = INT32_MAX, y0 = INT32_MAX, x1 = INT32_MIN, y1 = INT32_MIN;
	for (UINT32 i = 0; i < n; i++)
	{
		const size_t used = strlen(line);
		(void)snprintf(line + used, sizeof(line) - used,
		               "%s%" PRIu32 "x%" PRIu32 " at %" PRId32 ",%" PRId32 "%s", i ? "; " : "",
		               m[i].Width, m[i].Height, m[i].Left, m[i].Top,
		               (m[i].Flags & DISPLAY_CONTROL_MONITOR_PRIMARY) ? " primary" : "");
		if (m[i].Left < x0)
			x0 = m[i].Left;
		if (m[i].Top < y0)
			y0 = m[i].Top;
		if ((INT64)m[i].Left + m[i].Width > x1)
			x1 = (INT64)m[i].Left + m[i].Width;
		if ((INT64)m[i].Top + m[i].Height > y1)
			y1 = (INT64)m[i].Top + m[i].Height;
	}
	rt_say("connection %u: layout %" PRIu32 " monitor(s): %s", d->c->id, n, line);
	if (n == 0)
		return;
	rt_scale(d->c, m[0].DesktopScaleFactor, m[0].DeviceScaleFactor);
	if (d->hold)
	{
		rt_say("connection %u: held: not resized", d->c->id);
		return;
	}
	resize(d->c, (UINT32)(x1 - x0), (UINT32)(y1 - y0));
}

/* A dynamic channel by its name (NULL if it can't be). */
static HANDLE open_dvc(rtPeerContext* c, const char* name)
{
	ULONG* id = NULL;
	DWORD len = 0;
	HANDLE h = NULL;
	if (WTSQuerySessionInformationA(c->vcm, WTS_CURRENT_SESSION, WTSSessionId, (LPSTR*)&id,
	                                &len) &&
	    id)
	{
		/* Not written to: the API just lacks the const. */
		h = WTSVirtualChannelOpenEx(*id, (LPSTR)name, WTS_CHANNEL_OPTION_DYNAMIC);
		WTSFreeMemory(id);
	}
	return h;
}

/* Both channels, once drdynvc is ready: each opened once, whatever comes of it. */
static void open_channels(rtDisplay* d)
{
	rtPeerContext* c = d->c;
	if (!d->dc_tried)
	{
		d->dc_tried = TRUE;
		d->dc = open_dvc(c, DISP_DVC_CHANNEL_NAME);
		rt_say("connection %u: display control: %s", c->id, d->dc ? "opening" : "opening failed");
	}
	if (!d->mc_tried)
	{
		d->mc_tried = TRUE;
		d->mc = open_dvc(c, RDPEMSC_DVC_CHANNEL_NAME);
		rt_say("connection %u: mouse cursor channel: %s", c->id,
		       d->mc ? "opening" : "opening failed");
	}
}

/* Whether the client opened a dynamic channel: 1 yes, 0 not yet, -1 it didn't (refused,
 * or gone). */
static int dvc_ready(HANDLE h)
{
	void* buf = NULL;
	DWORD len = 0;
	if (!WTSVirtualChannelQuery(h, WTSVirtualChannelReady, &buf, &len))
		return -1;
	const BOOL ready = buf && len >= sizeof(BOOL) && *(BOOL*)buf;
	WTSFreeMemory(buf);
	return ready ? 1 : 0;
}

/* The next whole message on a channel, NULL when there is none (the caller frees it). */
static BYTE* dvc_message(HANDLE h, ULONG* n)
{
	ULONG size = 0;
	if (!WTSVirtualChannelRead(h, 0, NULL, 0, &size))
		return NULL;
	/* An empty message too is taken off the queue: read with no room, it would stay. */
	BYTE* buf = malloc(size ? size : 1);
	if (!buf)
		return NULL;
	if (!WTSVirtualChannelRead(h, 0, (PCHAR)buf, size ? size : 1, n))
	{
		free(buf);
		return NULL;
	}
	return buf;
}

static UINT32 le32(const BYTE* p)
{
	return p[0] | (p[1] << 8) | ((UINT32)p[2] << 16) | ((UINT32)p[3] << 24);
}

static void put32(BYTE* p, UINT32 v)
{
	for (size_t i = 0; i < 4; i++)
		p[i] = (BYTE)(v >> (8 * i));
}

/* Display Control (the connection's thread): the client's opening, then the capabilities
 * (MS-RDPEDISP 2.2.2.1), then its layouts (2.2.2.2: the header, the monitors' size and
 * count, then 40 bytes a monitor). Of several layouts in one turn the last is followed. */
static void dc_poll(rtDisplay* d)
{
	rtPeerContext* c = d->c;
	if (!d->dc || d->dc_refused)
		return;
	if (!d->dc_open)
	{
		const int ready = dvc_ready(d->dc);
		if (ready < 0)
		{
			d->dc_refused = TRUE;
			rt_say("connection %u: display control: the client didn't open it", c->id);
			return;
		}
		if (ready == 0)
			return;
		BYTE caps[20] = { 0 };
		put32(caps, DISPLAY_CONTROL_PDU_TYPE_CAPS);
		put32(caps + 4, sizeof(caps));
		put32(caps + 8, MAX_MONITORS);
		put32(caps + 12, 8192);
		put32(caps + 16, 8192);
		ULONG written = 0;
		d->dc_open = TRUE;
		const BOOL ok = WTSVirtualChannelWrite(d->dc, (PCHAR)caps, sizeof(caps), &written) &&
		                written == sizeof(caps);
		rt_say("connection %u: display control: %s", c->id,
		       ok ? "open, capabilities sent" : "open, sending the capabilities failed");
	}
	DISPLAY_CONTROL_MONITOR_LAYOUT m[MAX_MONITORS];
	UINT32 count = 0;
	BOOL got = FALSE;
	BYTE* buf = NULL;
	ULONG n = 0;
	while ((buf = dvc_message(d->dc, &n)))
	{
		const UINT32 type = n >= 8 ? le32(buf) : 0;
		const UINT32 size = n >= 16 ? le32(buf + 8) : 0;
		const UINT32 num = n >= 16 ? le32(buf + 12) : 0;
		if (type != DISPLAY_CONTROL_PDU_TYPE_MONITOR_LAYOUT || n < 16 ||
		    size != DISPLAY_CONTROL_MONITOR_LAYOUT_SIZE || num > MAX_MONITORS ||
		    16 + (size_t)num * size > n)
		{
			rt_say("connection %u: display control: unexpected message (%lu bytes, type %" PRIu32
			       ", %" PRIu32 " monitor(s) of %" PRIu32 " bytes)",
			       c->id, (unsigned long)n, type, num, size);
			free(buf);
			continue;
		}
		for (UINT32 i = 0; i < num; i++)
		{
			const BYTE* p = buf + 16 + (size_t)i * size;
			m[i] = (DISPLAY_CONTROL_MONITOR_LAYOUT){ .Flags = le32(p),
				                                     .Left = (INT32)le32(p + 4),
				                                     .Top = (INT32)le32(p + 8),
				                                     .Width = le32(p + 12),
				                                     .Height = le32(p + 16),
				                                     .PhysicalWidth = le32(p + 20),
				                                     .PhysicalHeight = le32(p + 24),
				                                     .Orientation = le32(p + 28),
				                                     .DesktopScaleFactor = le32(p + 32),
				                                     .DeviceScaleFactor = le32(p + 36) };
		}
		count = num;
		got = TRUE;
		free(buf);
	}
	if (got)
		follow(d, m, count);
}

/* Write one message on the mouse cursor channel. */
static BOOL mc_write(rtDisplay* d, const BYTE* data, size_t len)
{
	ULONG written = 0;
	return WTSVirtualChannelWrite(d->mc, (PCHAR)data, (ULONG)len, &written) && written == len;
}

/* The mouse cursor channel (the connection's thread): its opening, then the client's
 * capabilities (MS-RDPEMSC 2.2.2.1: the header, then sets of signature "CAPS", version
 * and size), answered with version 1 (2.2.2.2). */
static void mc_poll(rtDisplay* d)
{
	rtPeerContext* c = d->c;
	if (!d->mc || d->mc_confirmed || d->mc_refused)
		return;
	const int ready = dvc_ready(d->mc);
	if (ready < 0)
	{
		d->mc_refused = TRUE;
		rt_say("connection %u: mouse cursor channel: the client didn't open it", c->id);
		return;
	}
	if (ready == 0)
		return;
	BYTE buf[256];
	ULONG n = 0;
	while (!d->mc_confirmed && WTSVirtualChannelRead(d->mc, 0, (PCHAR)buf, sizeof(buf), &n))
	{
		if (n < 4 || buf[0] != PDUTYPE_CS_CAPS_ADVERTISE)
		{
			rt_say("connection %u: mouse cursor channel: unexpected message (%lu bytes, type %u)",
			       c->id, (unsigned long)n, n ? buf[0] : 0u);
			continue;
		}
		char versions[64] = { 0 };
		BOOL v1 = FALSE;
		for (ULONG i = 4; i + 12 <= n; i += 12)
		{
			const UINT32 version = buf[i + 4] | (buf[i + 5] << 8) | (buf[i + 6] << 16) |
			                       ((UINT32)buf[i + 7] << 24);
			const size_t used = strlen(versions);
			(void)snprintf(versions + used, sizeof(versions) - used, "%s%" PRIu32,
			               used ? " " : "", version);
			v1 = v1 || version == RDP_MOUSE_CURSOR_CAPVERSION_1;
		}
		rt_say("connection %u: mouse cursor channel: the client advertises version(s) %s", c->id,
		       versions);
		if (!v1)
			continue;
		const BYTE confirm[16] = { PDUTYPE_SC_CAPS_CONFIRM, 0, 0, 0, 'C', 'A', 'P', 'S', 1, 0, 0,
			                       0, 12, 0, 0, 0 };
		d->mc_confirmed = mc_write(d, confirm, sizeof(confirm));
		rt_say("connection %u: mouse cursor channel: version 1 %s", c->id,
		       d->mc_confirmed ? "confirmed" : "not confirmed (sending failed)");
	}
}

static BOOL display_poll(rtPeerContext* c)
{
	rtDisplay* d = of(c);
	if (!c->activated)
		return TRUE;
	if ((!d->dc_tried || !d->mc_tried) &&
	    WTSVirtualChannelManagerGetDrdynvcState(c->vcm) == DRDYNVC_STATE_READY)
		open_channels(d);
	dc_poll(d);
	mc_poll(d);
	return TRUE;
}

/* A 32x32 shape of one colour (BGRA; bpp 32, 24 or 1), rows padded to 2 bytes (32
 * pixels need none). and_set: every AND bit set (transparent where the XOR mask is
 * clear). The masks are the caller's to free. */
static BOOL shape(UINT32 bpp, const BYTE bgra[4], BOOL and_set, BYTE** xor, UINT32* xor_len,
                  BYTE** and, UINT32* and_len)
{
	*xor_len = SHAPE * SHAPE * bpp / 8;
	*and_len = SHAPE * SHAPE / 8;
	*xor = calloc(1, *xor_len);
	*and = malloc(*and_len);
	if (!*xor || !*and)
	{
		free(*xor);
		free(*and);
		return FALSE;
	}
	memset(*and, and_set ? 0xFF : 0x00, *and_len);
	const UINT32 bytes = bpp / 8; /* 1 bpp: the XOR mask stays clear */
	for (UINT32 i = 0; bytes && i < SHAPE * SHAPE; i++)
		memcpy(*xor + i * bytes, bgra, bytes);
	return TRUE;
}

/* The main channel's shapes, by name. */
static const struct
{
	const char* name;
	UINT16 slot;
	UINT32 bpp;
	BYTE bgra[4];
	BOOL and_set;
} shapes[] = { { "new", 0, 32, { 0xFF, 0x00, 0xFF, 0xFF }, FALSE },
	           { "color", 1, 24, { 0x00, 0xFF, 0x00, 0xFF }, FALSE },
	           { "transparent", 2, 32, { 0, 0, 0, 0 }, TRUE },
	           { "mono-hidden", 3, 1, { 0, 0, 0, 0 }, TRUE } };

static BOOL send_shape(rtPeerContext* c, size_t k)
{
	rdpPointerUpdate* p = c->_p.update->pointer;
	BYTE *xor = NULL, *and = NULL;
	UINT32 xl = 0, al = 0;
	if (!shape(shapes[k].bpp, shapes[k].bgra, shapes[k].and_set, &xor, &xl, &and, &al))
		return FALSE;
	POINTER_COLOR_UPDATE color = { .cacheIndex = shapes[k].slot,
		                           .width = SHAPE,
		                           .height = SHAPE,
		                           .lengthAndMask = (UINT16)al,
		                           .lengthXorMask = (UINT16)xl,
		                           .xorMaskData = xor,
		                           .andMaskData = and };
	BOOL ok = FALSE;
	if (shapes[k].bpp == 24)
		ok = p->PointerColor(c->_p.update->context, &color);
	else
	{
		POINTER_NEW_UPDATE pn = { .xorBpp = shapes[k].bpp, .colorPtrAttr = color };
		ok = p->PointerNew(c->_p.update->context, &pn);
	}
	free(xor);
	free(and);
	return ok;
}

static BOOL system_pointer(rtPeerContext* c, UINT32 type)
{
	POINTER_SYSTEM_UPDATE sys = { .type = type };
	return c->_p.update->pointer->PointerSystem(c->_p.update->context, &sys);
}

/* "cursor channel ...": a pointer update on the mouse cursor channel (MS-RDPEMSC 2.2.3.1:
 * the header, then the update's own fields, little-endian). */
static void channel_command(rtDisplay* d, const char* what)
{
	rtPeerContext* c = d->c;
	unsigned slot = 0;
	char extra[2] = { 0 };
	if (!d->mc_confirmed)
	{
		rt_say("connection %u: cursor channel %s: the channel isn't open", c->id, what);
		return;
	}
	const size_t xl = SHAPE * SHAPE * 4, al = SHAPE * SHAPE / 8;
	BYTE* pdu = calloc(1, 20 + xl + al);
	size_t len = 4;
	if (!pdu)
		return;
	pdu[0] = PDUTYPE_SC_MOUSEPTR_UPDATE;
	if (strcmp(what, "new") == 0)
	{
		/* TS_POINTERATTRIBUTE: xorBpp, cacheIndex, hotSpot, width, height, the masks'
		 * lengths, the XOR mask (yellow, opaque), the AND mask (clear). */
		const UINT16 f[8] = { 32, 0, 0, 0, SHAPE, SHAPE, (UINT16)al, (UINT16)xl };
		pdu[1] = TS_UPDATETYPE_MOUSEPTR_POINTER;
		for (size_t i = 0; i < 8; i++, len += 2)
		{
			pdu[len] = (BYTE)(f[i] & 0xFF);
			pdu[len + 1] = (BYTE)(f[i] >> 8);
		}
		for (size_t i = 0; i < SHAPE * SHAPE; i++, len += 4)
		{
			const BYTE yellow[4] = { 0x00, 0xFF, 0xFF, 0xFF };
			memcpy(pdu + len, yellow, 4);
		}
		len += al;
	}
	else if (strcmp(what, "hide") == 0)
		pdu[1] = TS_UPDATETYPE_MOUSEPTR_SYSTEM_NULL;
	else if (strcmp(what, "default") == 0)
		pdu[1] = TS_UPDATETYPE_MOUSEPTR_SYSTEM_DEFAULT;
	else if (sscanf(what, "cached %u %1s", &slot, extra) == 1 && slot <= UINT16_MAX)
	{
		pdu[1] = TS_UPDATETYPE_MOUSEPTR_CACHED;
		pdu[4] = (BYTE)(slot & 0xFF);
		pdu[5] = (BYTE)(slot >> 8);
		len = 6;
	}
	else
	{
		free(pdu);
		rt_say("connection %u: unknown command \"cursor channel %s\"", c->id, what);
		return;
	}
	const BOOL ok = mc_write(d, pdu, len);
	free(pdu);
	rt_say("connection %u: cursor channel %s %s", c->id, what, ok ? "sent" : "failed");
}

static BOOL display_command(rtPeerContext* c, const char* line)
{
	rtDisplay* d = of(c);
	unsigned w = 0, h = 0, slot = 0;
	char extra[2] = { 0 };
	if (strcmp(line, "disp hold on") == 0 || strcmp(line, "disp hold off") == 0)
	{
		d->hold = strcmp(line, "disp hold on") == 0;
		rt_say("connection %u: disp hold %s", c->id, d->hold ? "on" : "off");
		return TRUE;
	}
	if (sscanf(line, "disp resize %ux%u %1s", &w, &h, extra) == 2)
	{
		if (w < 200 || h < 200 || w > 8192 || h > 8192)
			rt_say("connection %u: disp resize: %ux%u is out of range", c->id, w, h);
		else
			resize(c, w, h);
		return TRUE;
	}
	if (strcmp(line, "cursor watch") == 0)
	{
		d->watch = TRUE;
		rt_say("connection %u: cursor watch on", c->id);
		return TRUE;
	}
	if (strncmp(line, "cursor channel ", 15) == 0)
	{
		channel_command(d, line + 15);
		return TRUE;
	}
	for (size_t k = 0; k < ARRAYSIZE(shapes); k++)
	{
		if (strncmp(line, "cursor ", 7) != 0 || strcmp(line + 7, shapes[k].name) != 0)
			continue;
		const BOOL ok = send_shape(c, k);
		if (ok)
			d->last_slot = shapes[k].slot;
		d->idle = FALSE;
		rt_say("connection %u: cursor %s %s (slot %u, %" PRIu32 " bpp)", c->id, shapes[k].name,
		       ok ? "sent" : "failed", (unsigned)shapes[k].slot, shapes[k].bpp);
		return TRUE;
	}
	if (sscanf(line, "cursor cached %u %1s", &slot, extra) == 1 && slot <= UINT16_MAX)
	{
		d->idle = FALSE;
		const BOOL ok = show_cursor(d, (UINT16)slot);
		if (ok)
			d->last_slot = (UINT16)slot;
		rt_say("connection %u: cursor cached %u %s", c->id, slot, ok ? "sent" : "failed");
		return TRUE;
	}
	if (strcmp(line, "cursor hide") == 0 || strcmp(line, "cursor idle") == 0 ||
	    strcmp(line, "cursor default") == 0)
	{
		const BOOL def = strcmp(line, "cursor default") == 0;
		const BOOL ok = system_pointer(c, def ? SYSPTR_DEFAULT : SYSPTR_NULL);
		d->idle = ok && strcmp(line, "cursor idle") == 0;
		rt_say("connection %u: %s %s", c->id, line, ok ? "sent" : "failed");
		return TRUE;
	}
	rt_say("connection %u: unknown command \"%s\"", c->id, line);
	return TRUE;
}

static void display_free(rtPeerContext* c)
{
	rtDisplay* d = of(c);
	if (!d)
		return;
	if (d->dc)
		(void)WTSVirtualChannelClose(d->dc);
	if (d->mc)
		(void)WTSVirtualChannelClose(d->mc);
	free(d);
	c->m[RT_DISPLAY] = NULL;
}

const rtModule rt_display_module = {
	.name = "display",
	.words = "disp cursor",
	.option = display_option,
	.init = display_init,
	.settings = display_settings,
	.post_connect = display_post_connect,
	.activate = display_activate,
	.poll = display_poll,
	.command = display_command,
	.free = display_free,
};
