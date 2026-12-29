/**
 * rt-server's module for RemoteApp (MS-RDPERP), on with --rail (rt-server.h). Licensed as
 * rt-server.c (Apache-2.0).
 *
 * To a client that asks for a program instead of a desktop, it plays the remote session's
 * side: the rail static channel (FreeRDP's server side, rail_main.c) and the window orders.
 * A client that doesn't ask gets the desktop, as without --rail. It goes with --gfx:
 * Windows sends each RemoteApp window's picture on a surface of its own of the graphics
 * pipeline, mapped to the window, and the client shows no other.
 *
 * The session outlives its connections, as on Windows: its windows are kept here, for the
 * whole server, and a client that comes back is told them again. On each connection: the
 * handshake, then the desktop hooked, with what a server sends after an auto-reconnect
 * (ARC began, each window, its icons, ARC completed with the z-order and active window).
 *
 * Every client message is logged:
 *   connection N: rail: client status 0xFLAGS
 *   connection N: rail: monitor X,Y WxH scale S     (each, before the windows are told)
 *   connection N: rail: work area L,T,R,B            (a system parameter; others: "system
 *                                                    parameters 0xMASK")
 *   connection N: rail: exec "PROGRAM" "ARGUMENTS"
 *   connection N: rail: activate ID on|off
 *   connection N: rail: syscommand ID close|minimize|maximize|restore|0xCODE
 *   connection N: rail: move ID L,T,R,B              (the window now covers this)
 *   connection N: rail: system menu ID at X,Y
 *   connection N: rail: application of ID asked        (Get Application ID)
 * and followed in the simple way: exec of a program it knows (notepad and paint) makes a
 * window, the first at 100,80, 640x400, notepad's blue at first and paint's green; "||alias"
 * is the program of that name; logoff.exe logs the session off; any other is answered as
 * "file not found". Activate raises the window; close deletes it and those it owns;
 * maximize gives it its monitor (the whole desktop where the client named none), or the
 * work area once the client sent one there, which windows already maximized there follow;
 * minimize and restore change its state, and a move its rectangle.
 * A window is of a process: each start of a program is a new one, and a window made by a
 * command is of its owner's, else (none, or no window here) of the active window's. Which is told when asked, with the
 * program's path; "rail names off": never.
 * A move to a monitor of another scale goes as on Windows (seen with Word): the size sent is
 * taken as it is, its place told; then the window is sized anew by the ratio of the scales,
 * its picture first and its size a moment later.
 *
 * A window's picture is its colour within a border of BORDER pixels in half that colour,
 * exactly (SolidFills), so that pixels tell which window shows and whether it is whole.
 *
 * Its commands (the FIFO's "rail ..."), each answered with a line "connection N: rail:
 * ..." once sent, or why not:
 *   rail window ID X,Y WxH RRGGBB [KIND] [owner=ID] [TITLE]   a new window; KIND is
 *                                 main (the default), dialog (a caption, no sizing), bare
 *                                 (a dialog as Office's are told of: without its caption
 *                                 and WS_VISIBLE, and never with them), popup
 *                                 (a menu: no caption, a tool window), shadow (a strip of
 *                                 the shadow Office lays round its windows), snapbar
 *                                 (Windows 11's Snap Layouts bar, over a dragged window)
 *   rail rect ID X,Y WxH          moved and sized by the program
 *   rail show ID normal|minimized|maximized|hidden
 *   rail restoring ID             out of minimized, told as Windows does at times: its
 *                                 state only; its place and size follow with a "rail rect"
 *   rail style ID passing|own     its style without caption, sizing border and WS_VISIBLE,
 *                                 as Office tells it again and again, and its own again
 *   rail style ID disabled|enabled    takes no input, as a window whose dialog has to be
 *                                 answered first (its own style from then on), and does again
 *   rail follow ID on|off|dialogs whether it is sized anew at another scale (on); dialogs:
 *                                 it is, but the dialogs it opens from then on do as Word's:
 *                                 they keep their size at another scale, and each move to or
 *                                 at one of more than 100 % makes them taller by it, but the
 *                                 first. One moved before gets taller by it, too, each time
 *                                 it becomes the active window there or no longer is, as
 *                                 Word's Find and Replace does. They have its invisible borders.
 *                                 "on" for such a dialog: it is one no more, as Word's
 *                                 aren't once Word itself is on a monitor of that scale
 *   rail frame ID N               its invisible borders at the left, right and bottom: N
 *                                 pixels at 100 %, rounded down at other scales (0). A move's
 *                                 rectangle has them, what is told of the window doesn't
 *   rail title ID TITLE
 *   rail delete ID                it closed (what it owns too)
 *   rail letters ID               a stroke as ClearType draws it, and a red line, on its
 *                                 picture (see rt_gfx_window_letters), until it is drawn anew
 *   rail icon ID                  its big (32x32) and small (16x16) icons, in its colour
 *   rail minmax ID WxH WxH        the smallest and largest size it takes
 *   rail cloak ID on|off
 *   rail loop ID KIND X,Y | rail loop ID end X,Y    a move or size loop begins or ends. A
 *                                 move sent meanwhile is logged ("in its loop"): Windows
 *                                 would take the window back as the loop ends
 *   rail desktop other|program    the session shows another screen (locked, say), or the
 *                                 program's again
 *   rail names on|off             tells which program a window is of, when asked (on)
 *   rail slow N                   a program's window comes N ms after the server said that it
 *                                 started, and that N ms after it was asked (0)
 *   rail deaf on|off              messages are logged but not followed (on)
 *   rail restart N                the computer restarts: the session with its windows is
 *                                 gone, and the connection with it, unsaid. Who signs in
 *                                 next is in session number N (as "set session N")
 *   rail windows                  what there is: "windows ID=X,Y WxH STATE ...", top first
 */
#include <stdio.h>
#include <string.h>

#include <winpr/crt.h>
#include <winpr/string.h>
#include <winpr/wtsapi.h>
#include <freerdp/freerdp.h>
#include <freerdp/rail.h>
#include <freerdp/window.h>
#include <freerdp/channels/rail.h>
#include <freerdp/channels/wtsvc.h>
#include <freerdp/server/rail.h>

#include "rt-server.h"

/* TS_WINDOW_LEVEL_SUPPORTED_EX (MS-RDPERP 2.2.1.1.2), which FreeRDP keeps to itself. */
#define WINDOW_LEVEL_EX 2

#define MAX_WINDOWS 16
#define MAX_EVENTS 128
#define BORDER 8
#define ICON_BIG 32
#define ICON_SMALL 16

typedef struct
{
	UINT32 id, owner, style, ex_style, show;
	INT32 x, y;
	UINT32 w, h;
	struct
	{
		INT32 x, y;
		UINT32 w, h;
	} normal; /* restored to */
	BYTE rgb[3];
	UINT32 process;   /* whose window it is */
	const char* path; /* and that program's file */
	BOOL icons, cloaked;
	BOOL fixed;   /* not sized anew at another scale */
	UINT32 frame; /* invisible borders at 100 % */
	BOOL loop;    /* its move loop runs */
	BOOL dialogs; /* the dialogs it opens are `word` */
	BOOL word;    /* a dialog as Word's ("rail follow ID dialogs") */
	BOOL moved;   /* it is one, and was moved before */
	INT32 sent[4]; /* to here: left, top, width, height */
	char title[80];
} rtWindow;

/* The session: one for the whole server, whichever connection shows it. */
static struct
{
	BOOL enabled; /* --rail */
	CRITICAL_SECTION lock;
	rtWindow w[MAX_WINDOWS]; /* the top one first */
	size_t count;
	UINT32 active; /* 0: none */
	UINT32 next_id;
	BOOL other_screen;
	BOOL deaf;
	BOOL nameless;    /* doesn't say which program a window is of */
	UINT32 slow;      /* ms, twice for each start */
	UINT32 processes; /* numbers given out */
	BOOL work_area_set;
	RECTANGLE_16 work_area;
} desk;

/* A client message, from the channel's thread to the connection's. */
typedef struct
{
	enum
	{
		EV_HANDSHAKE,
		EV_EXEC,
		EV_ACTIVATE,
		EV_SYSCOMMAND,
		EV_MOVE,
		EV_WORK_AREA,
		EV_APP_ID
	} kind;
	UINT32 id;
	UINT32 value;
	RECTANGLE_16 rect; /* read as signed */
	char program[128];
	char arguments[128];
} rtRailEvent;

/* A window's picture at one client. */
typedef struct
{
	UINT32 window; /* 0: none */
	UINT16 surface;
	UINT32 w, h;
	BYTE rgb[3];
} rtPicture;

typedef struct
{
	RailServerContext* rail;
	BOOL started; /* its thread runs */
	BOOL hooked;
	volatile BOOL extended; /* it takes the extended answer on a window's application */
	CRITICAL_SECTION lock;  /* guards the queue */
	rtRailEvent queue[MAX_EVENTS];
	size_t queued;
	rtPicture pictures[MAX_WINDOWS]; /* the connection's thread's */
	UINT16 surfaces;                 /* numbers given out */
} rtRail;

static const char* const colours_of[] = { "3060C0", "C06030", "30A050", "A03090" };

/* --- The session ------------------------------------------------------------------- */

static rtWindow* find_window(UINT32 id)
{
	for (size_t i = 0; i < desk.count; i++)
		if (desk.w[i].id == id)
			return &desk.w[i];
	return NULL;
}

static void set_colour(rtWindow* w, const char* hex)
{
	unsigned v = 0;
	(void)sscanf(hex, "%6x", &v);
	w->rgb[0] = (BYTE)(v >> 16);
	w->rgb[1] = (BYTE)(v >> 8);
	w->rgb[2] = (BYTE)v;
}

/* A new window, on top. NULL: no room, or the number is taken. */
static rtWindow* add_window(UINT32 id, INT32 x, INT32 y, UINT32 w, UINT32 h)
{
	if (desk.count >= MAX_WINDOWS || id == 0 || find_window(id))
		return NULL;
	memmove(&desk.w[1], &desk.w[0], desk.count * sizeof(desk.w[0]));
	desk.count++;
	rtWindow* n = &desk.w[0];
	memset(n, 0, sizeof(*n));
	n->id = id;
	n->show = WINDOW_SHOW;
	n->style = WS_VISIBLE | WS_CLIPSIBLINGS | WS_OVERLAPPEDWINDOW;
	n->ex_style = WS_EX_WINDOWEDGE;
	n->x = n->normal.x = x;
	n->y = n->normal.y = y;
	n->w = n->normal.w = w;
	n->h = n->normal.h = h;
	set_colour(n, colours_of[0]);
	return n;
}

static void raise_window(UINT32 id)
{
	for (size_t i = 0; i < desk.count; i++)
		if (desk.w[i].id == id)
		{
			const rtWindow w = desk.w[i];
			memmove(&desk.w[1], &desk.w[0], i * sizeof(desk.w[0]));
			desk.w[0] = w;
			return;
		}
}

static void end_session(void)
{
	EnterCriticalSection(&desk.lock);
	desk.count = 0;
	desk.active = 0;
	desk.next_id = 0;
	desk.slow = 0;
	desk.other_screen = FALSE;
	desk.work_area_set = FALSE;
	LeaveCriticalSection(&desk.lock);
}

static const char* show_name(UINT32 show)
{
	switch (show)
	{
		case WINDOW_HIDE:
			return "hidden";
		case WINDOW_SHOW_MINIMIZED:
			return "minimized";
		case WINDOW_SHOW_MAXIMIZED:
			return "maximized";
		default:
			return "normal";
	}
}

/* The windows' pictures at this client: a surface of the graphics pipeline for each, made
 * again when its size or colour changes, and gone with it. Before the pipeline is up
 * nothing: rt-gfx.c calls rt_rail_draw_anew then. */
static BOOL draw_windows(rtPeerContext* c)
{
	rtRail* r = c->m[RT_RAIL];
	BOOL ok = TRUE;
	if (!r || !r->hooked || !rt_gfx_active(c))
		return TRUE;
	EnterCriticalSection(&desk.lock);
	for (size_t i = 0; i < MAX_WINDOWS && ok; i++)
	{
		rtPicture* p = &r->pictures[i];
		const rtWindow* w = p->window ? find_window(p->window) : NULL;
		if (!p->window || (w && w->w == p->w && w->h == p->h && memcmp(w->rgb, p->rgb, 3) == 0))
			continue;
		ok = rt_gfx_window_gone(c, p->surface);
		p->window = 0;
	}
	for (size_t i = desk.count; i-- > 0 && ok;)
	{
		const rtWindow* w = &desk.w[i];
		rtPicture* free_one = NULL;
		BOOL has = w->show == WINDOW_HIDE || w->show == WINDOW_SHOW_MINIMIZED;
		for (size_t k = 0; k < MAX_WINDOWS && !has; k++)
		{
			has = r->pictures[k].window == w->id;
			if (!r->pictures[k].window)
				free_one = &r->pictures[k];
		}
		/* No surface may be that large: only the window is told of. */
		if (has || !free_one || w->w > 32766 || w->h > 32766)
			continue;
		r->surfaces = (UINT16)(r->surfaces % 30000 + 1);
		free_one->window = w->id;
		free_one->surface = (UINT16)(r->surfaces + 1);
		free_one->w = w->w;
		free_one->h = w->h;
		memcpy(free_one->rgb, w->rgb, 3);
		ok = rt_gfx_window(c, free_one->surface, w->id, w->w, w->h, w->rgb, BORDER);
	}
	LeaveCriticalSection(&desk.lock);
	if (!ok)
		rt_say("connection %u: rail: drawing failed", c->id);
	return ok;
}

BOOL rt_rail_draw_anew(rtPeerContext* c)
{
	rtRail* r = c->m[RT_RAIL];
	if (r)
		memset(r->pictures, 0, sizeof(r->pictures));
	return draw_windows(c);
}

/* --- Window orders (the connection's thread) ---------------------------------------- */

#define ALL_FIELDS                                                                        \
	(WINDOW_ORDER_FIELD_OWNER | WINDOW_ORDER_FIELD_STYLE | WINDOW_ORDER_FIELD_SHOW |      \
	 WINDOW_ORDER_FIELD_TITLE | WINDOW_ORDER_FIELD_CLIENT_AREA_OFFSET |                   \
	 WINDOW_ORDER_FIELD_CLIENT_AREA_SIZE | WINDOW_ORDER_FIELD_WND_OFFSET |                \
	 WINDOW_ORDER_FIELD_WND_CLIENT_DELTA | WINDOW_ORDER_FIELD_WND_SIZE |                  \
	 WINDOW_ORDER_FIELD_WND_RECTS | WINDOW_ORDER_FIELD_VIS_OFFSET | WINDOW_ORDER_FIELD_VISIBILITY)
#define RECT_FIELDS                                                                       \
	(ALL_FIELDS & ~(WINDOW_ORDER_FIELD_OWNER | WINDOW_ORDER_FIELD_STYLE |                 \
	                WINDOW_ORDER_FIELD_SHOW | WINDOW_ORDER_FIELD_TITLE))

static BOOL begin(rtPeerContext* c)
{
	rdpUpdate* u = c->_p.update;
	return u->BeginPaint(u->context);
}

static BOOL end(rtPeerContext* c)
{
	rdpUpdate* u = c->_p.update;
	return u->EndPaint(u->context);
}

static BOOL send_window(rtPeerContext* c, const rtWindow* w, BOOL create, UINT32 fields)
{
	rdpWindowUpdate* o = c->_p.update->window;
	WINDOW_ORDER_INFO info = { 0 };
	WINDOW_STATE_ORDER s = { 0 };
	info.windowId = w->id;
	info.fieldFlags = WINDOW_ORDER_TYPE_WINDOW | fields | (create ? WINDOW_ORDER_STATE_NEW : 0);
	s.ownerWindowId = w->owner;
	s.style = w->style;
	s.extendedStyle = w->ex_style;
	s.showState = w->show;
	size_t chars = 0;
	WCHAR* title = ConvertUtf8ToWCharAlloc(w->title, &chars);
	if (!title)
		return FALSE;
	s.titleInfo.string = title;
	s.titleInfo.length = (UINT16)(chars * sizeof(WCHAR));
	s.windowOffsetX = s.visibleOffsetX = s.clientOffsetX = w->x;
	s.windowOffsetY = s.visibleOffsetY = s.clientOffsetY = w->y;
	s.windowWidth = s.clientAreaWidth = w->w;
	s.windowHeight = s.clientAreaHeight = w->h;
	RECTANGLE_16 whole = { 0, 0, (UINT16)w->w, (UINT16)w->h };
	s.numWindowRects = s.numVisibilityRects = 1;
	s.windowRects = s.visibilityRects = &whole;
	const BOOL ok = create ? o->WindowCreate(o->context ? o->context : &c->_p, &info, &s)
	                       : o->WindowUpdate(o->context ? o->context : &c->_p, &info, &s);
	free(title);
	return ok;
}

static BOOL send_icon(rtPeerContext* c, const rtWindow* w, BOOL big)
{
	const UINT32 n = big ? ICON_BIG : ICON_SMALL;
	BYTE colour[ICON_BIG * ICON_BIG * 4];
	BYTE mask[ICON_BIG * 4] = { 0 }; /* rows of whole DWORDs, all of it opaque */
	for (UINT32 i = 0; i < n * n; i++)
	{
		colour[4 * i] = w->rgb[2];
		colour[4 * i + 1] = w->rgb[1];
		colour[4 * i + 2] = w->rgb[0];
		colour[4 * i + 3] = 0xFF;
	}
	ICON_INFO icon = { 0 };
	icon.cacheEntry = big ? 0 : 1;
	icon.cacheId = 0;
	icon.bpp = 32;
	icon.width = icon.height = n;
	icon.cbBitsMask = n * 4;
	icon.bitsMask = mask;
	icon.cbBitsColor = n * n * 4;
	icon.bitsColor = colour;
	WINDOW_ICON_ORDER order = { &icon };
	WINDOW_ORDER_INFO info = { 0 };
	info.windowId = w->id;
	info.fieldFlags = WINDOW_ORDER_TYPE_WINDOW | WINDOW_ORDER_ICON |
	                  (big ? WINDOW_ORDER_FIELD_ICON_BIG : 0);
	return c->_p.update->window->WindowIcon(&c->_p, &info, &order);
}

static BOOL send_icons(rtPeerContext* c, const rtWindow* w)
{
	return send_icon(c, w, TRUE) && send_icon(c, w, FALSE);
}

static BOOL send_desktop(rtPeerContext* c, UINT32 flags)
{
	UINT32 ids[MAX_WINDOWS];
	for (size_t i = 0; i < desk.count; i++)
		ids[i] = desk.w[i].id;
	WINDOW_ORDER_INFO info = { 0 };
	info.fieldFlags = WINDOW_ORDER_TYPE_DESKTOP | flags;
	MONITORED_DESKTOP_ORDER d = { desk.active, (UINT32)desk.count, ids };
	return c->_p.update->window->MonitoredDesktop(&c->_p, &info, &d);
}

#define ORDER_AND_ACTIVE (WINDOW_ORDER_FIELD_DESKTOP_ZORDER | WINDOW_ORDER_FIELD_DESKTOP_ACTIVE_WND)

/* The desktop is hooked: what the session has, as after an auto-reconnect. */
static BOOL hook(rtPeerContext* c)
{
	rtRail* r = c->m[RT_RAIL];
	const rdpSettings* s = c->_p.settings;
	for (UINT32 i = 0; i < freerdp_settings_get_uint32(s, FreeRDP_MonitorCount); i++)
	{
		const rdpMonitor* m = freerdp_settings_get_pointer_array(s, FreeRDP_MonitorDefArray, i);
		if (m)
			rt_say("connection %u: rail: monitor %d,%d %dx%d scale %" PRIu32, c->id, m->x, m->y,
			       m->width, m->height, m->attributes.desktopScaleFactor);
	}
	BOOL ok = begin(c);
	EnterCriticalSection(&desk.lock);
	if (desk.other_screen)
	{
		WINDOW_ORDER_INFO info = { 0 };
		info.fieldFlags = WINDOW_ORDER_TYPE_DESKTOP | WINDOW_ORDER_FIELD_DESKTOP_NONE;
		ok = ok && c->_p.update->window->NonMonitoredDesktop(&c->_p, &info);
	}
	else
	{
		ok = ok && send_desktop(c, WINDOW_ORDER_FIELD_DESKTOP_HOOKED |
		                               WINDOW_ORDER_FIELD_DESKTOP_ARC_BEGAN);
		for (size_t i = desk.count; i-- > 0 && ok;)
			ok = send_window(c, &desk.w[i], TRUE, ALL_FIELDS) &&
			     (!desk.w[i].icons || send_icons(c, &desk.w[i]));
		ok = ok && send_desktop(c, WINDOW_ORDER_FIELD_DESKTOP_HOOKED |
		                               WINDOW_ORDER_FIELD_DESKTOP_ARC_COMPLETED | ORDER_AND_ACTIVE);
		for (size_t i = 0; i < desk.count && ok; i++)
			if (desk.w[i].cloaked)
			{
				const RAIL_CLOAK cloak = { desk.w[i].id, TRUE };
				ok = r->rail->ServerCloak(r->rail, &cloak) == CHANNEL_RC_OK;
			}
	}
	const size_t n = desk.count;
	const BOOL other = desk.other_screen;
	LeaveCriticalSection(&desk.lock);
	ok = end(c) && ok;
	r->hooked = TRUE;
	rt_say("connection %u: rail: %s, %lu window(s)%s", c->id,
	       other ? "not hooked (another screen)" : "desktop hooked", (unsigned long)n,
	       ok ? "" : ": sending failed");
	return ok && draw_windows(c);
}

/* The order or the active window changed, or a window's picture: told, and drawn. */
static BOOL tell_desktop(rtPeerContext* c)
{
	EnterCriticalSection(&desk.lock);
	const BOOL ok = desk.other_screen || (begin(c) && send_desktop(c, ORDER_AND_ACTIVE) && end(c));
	LeaveCriticalSection(&desk.lock);
	return ok && draw_windows(c);
}

/* Window `id` as it is now: the fields given. */
static BOOL tell_window(rtPeerContext* c, UINT32 id, BOOL create, UINT32 fields)
{
	EnterCriticalSection(&desk.lock);
	const rtWindow* w = find_window(id);
	const BOOL ok = w && begin(c) && send_window(c, w, create, fields) && end(c);
	LeaveCriticalSection(&desk.lock);
	return ok && tell_desktop(c);
}

/* It closes, and what it owns first. */
static BOOL delete_window(rtPeerContext* c, UINT32 id)
{
	BOOL ok = begin(c);
	EnterCriticalSection(&desk.lock);
	for (size_t i = 0; i < desk.count;)
	{
		const UINT32 k = desk.w[i].id;
		if (k != id && desk.w[i].owner != id)
		{
			i++;
			continue;
		}
		WINDOW_ORDER_INFO info = { 0 };
		info.windowId = k;
		info.fieldFlags = WINDOW_ORDER_TYPE_WINDOW | WINDOW_ORDER_STATE_DELETED;
		ok = ok && c->_p.update->window->WindowDelete(&c->_p, &info);
		desk.count--;
		memmove(&desk.w[i], &desk.w[i + 1], (desk.count - i) * sizeof(desk.w[0]));
		rt_say("connection %u: rail: window %" PRIu32 " deleted", c->id, k);
	}
	if (!find_window(desk.active))
		desk.active = desk.count ? desk.w[0].id : 0;
	LeaveCriticalSection(&desk.lock);
	return end(c) && ok && tell_desktop(c);
}

/* The monitor under the middle of `w`, else the whole desktop. */
static RECTANGLE_16 monitor_of(const rdpSettings* s, const rtWindow* w)
{
	const INT32 x = w->x + (INT32)(w->w / 2), y = w->y + (INT32)(w->h / 2);
	const UINT32 n = freerdp_settings_get_uint32(s, FreeRDP_MonitorCount);
	for (UINT32 i = 0; i < n; i++)
	{
		const rdpMonitor* m = freerdp_settings_get_pointer_array(s, FreeRDP_MonitorDefArray, i);
		if (m && x >= m->x && x < m->x + m->width && y >= m->y && y < m->y + m->height)
			return (RECTANGLE_16){ (UINT16)m->x, (UINT16)m->y, (UINT16)(m->x + m->width),
				                   (UINT16)(m->y + m->height) };
	}
	return (RECTANGLE_16){ 0, 0, (UINT16)freerdp_settings_get_uint32(s, FreeRDP_DesktopWidth),
		                   (UINT16)freerdp_settings_get_uint32(s, FreeRDP_DesktopHeight) };
}

/* The scale, in percent, of the monitor under the middle of `w`. */
static UINT32 scale_of(const rdpSettings* s, const rtWindow* w)
{
	const INT32 x = w->x + (INT32)(w->w / 2), y = w->y + (INT32)(w->h / 2);
	const UINT32 n = freerdp_settings_get_uint32(s, FreeRDP_MonitorCount);
	for (UINT32 i = 0; i < n; i++)
	{
		const rdpMonitor* m = freerdp_settings_get_pointer_array(s, FreeRDP_MonitorDefArray, i);
		if (m && x >= m->x && x < m->x + m->width && y >= m->y && y < m->y + m->height)
			return m->attributes.desktopScaleFactor ? m->attributes.desktopScaleFactor : 100;
	}
	return 100;
}

/* Over its monitor, or the work area if that is on it. */
static void fill_monitor(const rdpSettings* s, rtWindow* w)
{
	RECTANGLE_16 r = monitor_of(s, w);
	const RECTANGLE_16* a = &desk.work_area;
	if (desk.work_area_set && (INT16)a->left >= (INT16)r.left && (INT16)a->left < (INT16)r.right &&
	    (INT16)a->top >= (INT16)r.top && (INT16)a->top < (INT16)r.bottom)
	{
		/* Windows cuts it to the monitor. */
		r.left = a->left;
		r.top = a->top;
		r.right = (UINT16)MIN((INT16)r.right, (INT16)a->right);
		r.bottom = (UINT16)MIN((INT16)r.bottom, (INT16)a->bottom);
	}
	w->x = (INT16)r.left;
	w->y = (INT16)r.top;
	w->w = (UINT32)((INT16)r.right - (INT16)r.left);
	w->h = (UINT32)((INT16)r.bottom - (INT16)r.top);
}

/* The work area changed: the windows maximized on its monitor follow it, as on Windows. */
static BOOL refill(rtPeerContext* c)
{
	const rdpSettings* s = c->_p.settings;
	UINT32 ids[MAX_WINDOWS];
	size_t n = 0;
	EnterCriticalSection(&desk.lock);
	for (size_t i = 0; i < desk.count; i++)
	{
		rtWindow* w = &desk.w[i];
		const rtWindow was = *w;
		if (w->show != WINDOW_SHOW_MAXIMIZED)
			continue;
		fill_monitor(s, w);
		if (w->x != was.x || w->y != was.y || w->w != was.w || w->h != was.h)
			ids[n++] = w->id;
	}
	LeaveCriticalSection(&desk.lock);
	BOOL ok = TRUE;
	for (size_t i = 0; i < n; i++)
		ok = tell_window(c, ids[i], FALSE, RECT_FIELDS) && ok;
	return ok;
}

/* Shown in state `show`: maximized over the work area, or back to its own rectangle. */
static BOOL show_window(rtPeerContext* c, UINT32 id, UINT32 show)
{
	const rdpSettings* s = c->_p.settings;
	EnterCriticalSection(&desk.lock);
	rtWindow* w = find_window(id);
	if (w)
	{
		if (w->show == WINDOW_SHOW)
		{
			w->normal.x = w->x;
			w->normal.y = w->y;
			w->normal.w = w->w;
			w->normal.h = w->h;
		}
		w->show = show;
		w->style &= ~(UINT32)(WS_MAXIMIZE | WS_MINIMIZE);
		if (show == WINDOW_SHOW_MAXIMIZED)
		{
			w->style |= WS_MAXIMIZE;
			fill_monitor(s, w);
		}
		else if (show == WINDOW_SHOW_MINIMIZED)
		{
			/* Where Windows parks it. */
			w->style |= WS_MINIMIZE;
			w->x = w->y = -32000;
			w->w = 160;
			w->h = 28;
		}
		else if (show == WINDOW_SHOW)
		{
			w->x = w->normal.x;
			w->y = w->normal.y;
			w->w = w->normal.w;
			w->h = w->normal.h;
		}
	}
	LeaveCriticalSection(&desk.lock);
	return !w || tell_window(c, id, FALSE,
	                         WINDOW_ORDER_FIELD_STYLE | WINDOW_ORDER_FIELD_SHOW |
	                             (show == WINDOW_HIDE ? 0 : RECT_FIELDS));
}

/* --- The channel's thread: log, and queue for the connection's ----------------------- */

static rtPeerContext* peer_of(RailServerContext* rail)
{
	return rail->custom;
}

static UINT queue(rtPeerContext* c, const rtRailEvent* ev)
{
	rtRail* r = c->m[RT_RAIL];
	EnterCriticalSection(&r->lock);
	const BOOL room = r->queued < MAX_EVENTS;
	if (room)
		r->queue[r->queued++] = *ev;
	LeaveCriticalSection(&r->lock);
	if (!room)
		rt_say("connection %u: rail: too many messages, one dropped", c->id);
	rt_wake(c);
	return CHANNEL_RC_OK;
}

static UINT on_handshake(RailServerContext* rail, const RAIL_HANDSHAKE_ORDER* o)
{
	rtPeerContext* c = peer_of(rail);
	rt_say("connection %u: rail: handshake (build %" PRIu32 ")", c->id, o->buildNumber);
	const rtRailEvent ev = { .kind = EV_HANDSHAKE };
	return queue(c, &ev);
}

static UINT on_client_status(RailServerContext* rail, const RAIL_CLIENT_STATUS_ORDER* o)
{
	rtPeerContext* c = peer_of(rail);
	rt_say("connection %u: rail: client status 0x%08" PRIX32, c->id, o->flags);
	((rtRail*)c->m[RT_RAIL])->extended =
	    (o->flags & TS_RAIL_CLIENTSTATUS_GET_APPID_RESPONSE_EX_SUPPORTED) != 0;
	return CHANNEL_RC_OK;
}

static UINT on_exec(RailServerContext* rail, const RAIL_EXEC_ORDER* o)
{
	rtPeerContext* c = peer_of(rail);
	rtRailEvent ev = { .kind = EV_EXEC };
	(void)snprintf(ev.program, sizeof(ev.program), "%s",
	               o->RemoteApplicationProgram ? o->RemoteApplicationProgram : "");
	(void)snprintf(ev.arguments, sizeof(ev.arguments), "%s",
	               o->RemoteApplicationArguments ? o->RemoteApplicationArguments : "");
	rt_say("connection %u: rail: exec \"%s\" \"%s\"", c->id, ev.program, ev.arguments);
	return queue(c, &ev);
}

static UINT on_sysparam(RailServerContext* rail, const RAIL_SYSPARAM_ORDER* o)
{
	rtPeerContext* c = peer_of(rail);
	if (o->param != SPI_SET_WORK_AREA && !(o->params & SPI_MASK_SET_WORK_AREA))
	{
		rt_say("connection %u: rail: system parameter 0x%08" PRIX32 " mask 0x%08" PRIX32, c->id,
		       o->param, o->params);
		return CHANNEL_RC_OK;
	}
	const rtRailEvent ev = { .kind = EV_WORK_AREA, .rect = o->workArea };
	rt_say("connection %u: rail: work area %d,%d,%d,%d", c->id, (INT16)ev.rect.left,
	       (INT16)ev.rect.top, (INT16)ev.rect.right, (INT16)ev.rect.bottom);
	return queue(c, &ev);
}

static UINT on_activate(RailServerContext* rail, const RAIL_ACTIVATE_ORDER* o)
{
	rtPeerContext* c = peer_of(rail);
	rt_say("connection %u: rail: activate %" PRIu32 " %s", c->id, o->windowId,
	       o->enabled ? "on" : "off");
	const rtRailEvent ev = { .kind = EV_ACTIVATE, .id = o->windowId, .value = o->enabled ? 1 : 0 };
	return queue(c, &ev);
}

static UINT on_syscommand(RailServerContext* rail, const RAIL_SYSCOMMAND_ORDER* o)
{
	rtPeerContext* c = peer_of(rail);
	char code[16];
	(void)snprintf(code, sizeof(code), "0x%04X", (unsigned)o->command);
	rt_say("connection %u: rail: syscommand %" PRIu32 " %s", c->id, o->windowId,
	       o->command == SC_CLOSE      ? "close"
	       : o->command == SC_MINIMIZE ? "minimize"
	       : o->command == SC_MAXIMIZE ? "maximize"
	       : o->command == SC_RESTORE  ? "restore"
	                                   : code);
	const rtRailEvent ev = { .kind = EV_SYSCOMMAND, .id = o->windowId, .value = o->command };
	return queue(c, &ev);
}

static UINT on_move(RailServerContext* rail, const RAIL_WINDOW_MOVE_ORDER* o)
{
	rtPeerContext* c = peer_of(rail);
	rt_say("connection %u: rail: move %" PRIu32 " %d,%d,%d,%d", c->id, o->windowId, o->left,
	       o->top, o->right, o->bottom);
	const rtRailEvent ev = { .kind = EV_MOVE,
		                     .id = o->windowId,
		                     .rect = { (UINT16)o->left, (UINT16)o->top, (UINT16)o->right,
		                               (UINT16)o->bottom } };
	return queue(c, &ev);
}

static UINT on_sysmenu(RailServerContext* rail, const RAIL_SYSMENU_ORDER* o)
{
	rt_say("connection %u: rail: system menu %" PRIu32 " at %d,%d", peer_of(rail)->id, o->windowId,
	       o->left, o->top);
	return CHANNEL_RC_OK;
}

static UINT on_get_app_id(RailServerContext* rail, const RAIL_GET_APPID_REQ_ORDER* o)
{
	rtPeerContext* c = peer_of(rail);
	rt_say("connection %u: rail: application of %" PRIu32 " asked", c->id, o->windowId);
	const rtRailEvent ev = { .kind = EV_APP_ID, .id = o->windowId };
	return queue(c, &ev);
}

/* --- What Windows would do (the connection's thread) --------------------------------- */

/* The program's name in what the client asked for: "||alias", a path or a name, without
 * ".exe". */
static void program_name(const char* program, char* out, size_t size)
{
	const char* p = program;
	for (const char* q = program; *q; q++)
		if (*q == '\\' || *q == '/' || *q == '|')
			p = q + 1;
	(void)snprintf(out, size, "%s", p);
	const size_t n = strlen(out);
	if (n > 4 && _stricmp(out + n - 4, ".exe") == 0)
		out[n - 4] = '\0';
}

static BOOL exec_result(rtPeerContext* c, const char* program, UINT16 code, UINT32 raw)
{
	rtRail* r = c->m[RT_RAIL];
	size_t chars = 0;
	WCHAR* name = ConvertUtf8ToWCharAlloc(program, &chars);
	if (!name)
		return FALSE;
	RAIL_EXEC_RESULT_ORDER o = { 0 };
	o.execResult = code;
	o.rawResult = raw;
	o.exeOrFile.string = name;
	o.exeOrFile.length = (UINT16)(chars * sizeof(WCHAR));
	const BOOL ok = r->rail->ServerExecResult(r->rail, &o) == CHANNEL_RC_OK;
	free(name);
	rt_say("connection %u: rail: exec result %u for \"%s\"%s", c->id, code, program,
	       ok ? "" : ": sending failed");
	return ok;
}

static BOOL run_program(rtPeerContext* c, const rtRailEvent* ev)
{
	char name[sizeof(ev->program)];
	program_name(ev->program, name, sizeof(name));
	/* As it is started without a console window: conhost.exe --headless logoff.exe. */
	if (_stricmp(name, "logoff") == 0 || strstr(ev->arguments, "logoff"))
	{
		end_session();
		return rt_run(c, "logoff");
	}
	const BOOL paint = _stricmp(name, "paint") == 0;
	if (!paint && _stricmp(name, "notepad") != 0)
		return exec_result(c, ev->program, RAIL_EXEC_E_FILE_NOT_FOUND, 2 /* ERROR_FILE_NOT_FOUND */);
	Sleep(desk.slow);
	if (!exec_result(c, ev->program, RAIL_EXEC_S_OK, 0))
		return FALSE;
	Sleep(desk.slow);
	EnterCriticalSection(&desk.lock);
	const UINT32 n = desk.next_id++;
	const UINT32 id = 100 + n;
	rtWindow* w = add_window(id, 100 + 40 * (INT32)(n % 8), 80 + 40 * (INT32)(n % 8), 640, 400);
	if (w)
	{
		set_colour(w, paint ? "209040" : colours_of[n % 4]);
		(void)snprintf(w->title, sizeof(w->title), paint ? "Untitled - Paint" : "Untitled - Notepad");
		w->process = 4000 + 4 * ++desk.processes;
		w->path = paint ? "C:\\Windows\\System32\\paint.exe" : "C:\\Windows\\System32\\notepad.exe";
		desk.active = id;
	}
	LeaveCriticalSection(&desk.lock);
	rt_say("connection %u: rail: window %" PRIu32 " %s", c->id, id, w ? "created" : "not created");
	return !w || tell_window(c, id, TRUE, ALL_FIELDS);
}

/* A * B / C, rounded to the nearest, as Windows' own. */
static INT32 mul_div(INT32 a, INT32 b, INT32 c)
{
	return (a * b + c / 2) / c;
}

/* The client moved it to L,T, W by H with its invisible borders. */
static BOOL move_window(rtPeerContext* c, UINT32 id, INT32 l, INT32 t, INT32 w, INT32 h)
{
	const rdpSettings* s = c->_p.settings;
	const UINT32 place = WINDOW_ORDER_FIELD_CLIENT_AREA_OFFSET | WINDOW_ORDER_FIELD_WND_OFFSET |
	                     WINDOW_ORDER_FIELD_VIS_OFFSET;
	EnterCriticalSection(&desk.lock);
	rtWindow* win = find_window(id);
	const BOOL loop = win->loop;
	const UINT32 was = scale_of(s, win);
	rtWindow to = *win;
	const INT32 b = (INT32)(win->frame * was / 100);
	to.x = l + b;
	to.y = t;
	to.w = (UINT32)MAX(w - 2 * b, 1);
	to.h = (UINT32)MAX(h - b, 1);
	const UINT32 now = scale_of(s, &to);
	const BOOL anew = now != was && !win->fixed && !win->word && win->show == WINDOW_SHOW;
	const INT32 b2 = (INT32)(win->frame * now / 100);
	BOOL same = FALSE;
	if (anew)
	{
		win->x = to.x = l + b2;
		win->y = t;
		to.w = (UINT32)MAX(mul_div(w, (INT32)now, (INT32)was) - 2 * b2, 1);
		to.h = (UINT32)MAX(mul_div(h, (INT32)now, (INT32)was) - b2, 1);
	}
	else
	{
		const rtWindow old = *win;
		if (win->word)
		{
			to.x = l + b2;
			to.w = (UINT32)MAX(w - 2 * b2, 1);
			to.h = (UINT32)MAX((win->moved ? mul_div(h, (INT32)now, 100) : h) - b2, 1);
			to.moved = TRUE;
			/* The same rectangle again: Windows does nothing, and tells nothing. */
			const INT32 sent[4] = { l, t, w, h };
			same = win->moved && memcmp(win->sent, sent, sizeof(sent)) == 0;
			memcpy(to.sent, sent, sizeof(sent));
		}
		*win = same ? old : to;
	}
	LeaveCriticalSection(&desk.lock);
	if (loop)
		rt_say("connection %u: rail: move %" PRIu32 " came in its loop", c->id, id);
	if (same)
		return TRUE;
	if (!anew)
		return tell_window(c, id, FALSE, RECT_FIELDS);
	rt_say("connection %u: rail: window %" PRIu32 " from %" PRIu32 " to %" PRIu32 " %%: %" PRIu32
	       "x%" PRIu32, c->id, id, was, now, to.w, to.h);
	if (!tell_window(c, id, FALSE, place))
		return FALSE;
	Sleep(100);
	EnterCriticalSection(&desk.lock);
	win = find_window(id);
	if (win)
	{
		win->w = to.w;
		win->h = to.h;
	}
	LeaveCriticalSection(&desk.lock);
	if (!draw_windows(c))
		return FALSE;
	Sleep(25);
	return tell_window(c, id, FALSE, RECT_FIELDS);
}

/* The program window `id` is of: its application (none of its own: the path again, as Windows
 * says of programs that name none), its process and that one's file; only the first to a
 * client that doesn't say it takes more. */
static BOOL tell_app_id(rtPeerContext* c, UINT32 id)
{
	rtRail* r = c->m[RT_RAIL];
	RAIL_GET_APPID_RESP_EX o = { 0 };
	const char* path = NULL;
	EnterCriticalSection(&desk.lock);
	const rtWindow* w = find_window(id);
	if (w && !desk.nameless)
	{
		path = w->path;
		o.processId = w->process;
	}
	LeaveCriticalSection(&desk.lock);
	if (!path)
		return TRUE;
	o.windowID = id;
	if (ConvertUtf8ToWChar(path, o.applicationID, ARRAYSIZE(o.applicationID)) < 0 ||
	    ConvertUtf8ToWChar(path, o.processImageName, ARRAYSIZE(o.processImageName)) < 0)
		return FALSE;
	RAIL_GET_APPID_RESP_ORDER plain = { .windowId = id };
	memcpy(plain.applicationId, o.applicationID, sizeof(plain.applicationId));
	const BOOL ok = (r->extended ? r->rail->ServerGetAppidRespEx(r->rail, &o)
	                             : r->rail->ServerGetAppidResp(r->rail, &plain)) == CHANNEL_RC_OK;
	rt_say("connection %u: rail: application of %" PRIu32 " %s: process %" PRIu32 " %s", c->id, id,
	       ok ? "told" : "not told", o.processId, path);
	return ok;
}

/* Window `id` becomes the active one: a dialog as Word's, that one or the one before, gets
 * taller by its monitor's scale, and a little wider to the left. */
static BOOL activate(rtPeerContext* c, UINT32 id)
{
	const rdpSettings* s = c->_p.settings;
	UINT32 grown[2];
	size_t n = 0;
	EnterCriticalSection(&desk.lock);
	const UINT32 ids[2] = { desk.active, id };
	for (size_t i = 0; i < 2 && desk.active != id; i++)
	{
		rtWindow* w = find_window(ids[i]);
		const UINT32 scale = w ? scale_of(s, w) : 100;
		if (!w || !w->word || !w->moved || scale == 100)
			continue;
		const UINT32 b = w->frame * scale / 100;
		w->x -= 3;
		w->w += 3;
		w->h = (UINT32)mul_div((INT32)(w->h + b), (INT32)scale, 100) - b;
		memset(w->sent, 0, sizeof(w->sent));
		grown[n++] = w->id;
	}
	desk.active = id;
	raise_window(id);
	LeaveCriticalSection(&desk.lock);
	BOOL ok = TRUE;
	for (size_t i = 0; i < n; i++)
	{
		rt_say("connection %u: rail: window %" PRIu32 " grew with the focus", c->id, grown[i]);
		ok = tell_window(c, grown[i], FALSE, RECT_FIELDS) && ok;
	}
	return tell_desktop(c) && ok;
}

static BOOL follow(rtPeerContext* c, const rtRailEvent* ev)
{
	rtRail* r = c->m[RT_RAIL];
	BOOL there = TRUE;
	switch (ev->kind)
	{
		case EV_HANDSHAKE:
			return r->hooked || hook(c);
		case EV_EXEC:
			return desk.deaf || run_program(c, ev);
		case EV_APP_ID:
			return tell_app_id(c, ev->id);
		case EV_WORK_AREA:
			EnterCriticalSection(&desk.lock);
			desk.work_area = ev->rect;
			desk.work_area_set = TRUE;
			LeaveCriticalSection(&desk.lock);
			return refill(c);
		default:
			break;
	}
	EnterCriticalSection(&desk.lock);
	there = find_window(ev->id) != NULL && !desk.deaf;
	LeaveCriticalSection(&desk.lock);
	if (!there)
		return TRUE;
	if (ev->kind == EV_ACTIVATE)
	{
		return !ev->value || activate(c, ev->id);
	}
	if (ev->kind == EV_MOVE)
	{
		const INT32 l = (INT16)ev->rect.left, t = (INT16)ev->rect.top;
		const INT32 w = (INT16)ev->rect.right - l, h = (INT16)ev->rect.bottom - t;
		if (w <= 0 || h <= 0)
			return TRUE;
		return move_window(c, ev->id, l, t, w, h);
	}
	switch (ev->value)
	{
		case SC_CLOSE:
			return delete_window(c, ev->id);
		case SC_MAXIMIZE:
			return show_window(c, ev->id, WINDOW_SHOW_MAXIMIZED);
		case SC_MINIMIZE:
			return show_window(c, ev->id, WINDOW_SHOW_MINIMIZED);
		case SC_RESTORE:
			return show_window(c, ev->id, WINDOW_SHOW);
		default:
			return TRUE;
	}
}

/* --- The hooks ---------------------------------------------------------------------- */

static BOOL rail_option(const char* arg)
{
	if (strcmp(arg, "--rail") != 0)
		return FALSE;
	if (!desk.enabled)
		InitializeCriticalSection(&desk.lock);
	desk.enabled = TRUE;
	return TRUE;
}

static BOOL rail_init(rtPeerContext* c)
{
	if (!desk.enabled)
		return TRUE;
	rtRail* r = c->m[RT_RAIL] = calloc(1, sizeof(*r));
	if (!r)
		return FALSE;
	InitializeCriticalSection(&r->lock);
	return TRUE;
}

static BOOL rail_settings(rtPeerContext* c, rdpSettings* s)
{
	if (!c->m[RT_RAIL])
		return TRUE;
	const UINT32 level = RAIL_LEVEL_SUPPORTED | RAIL_LEVEL_SHELL_INTEGRATION_SUPPORTED |
	                     RAIL_LEVEL_HIDE_MINIMIZED_APPS_SUPPORTED |
	                     RAIL_LEVEL_WINDOW_CLOAKING_SUPPORTED | RAIL_LEVEL_HANDSHAKE_EX_SUPPORTED;
	/* The mode is read again from the Client Info PDU: whether the client asks for it. */
	return freerdp_settings_set_bool(s, FreeRDP_RemoteApplicationMode, TRUE) &&
	       freerdp_settings_set_uint32(s, FreeRDP_RemoteApplicationSupportLevel, level) &&
	       freerdp_settings_set_uint32(s, FreeRDP_RemoteApplicationSupportMask, level) &&
	       freerdp_settings_set_uint32(s, FreeRDP_RemoteWndSupportLevel,
	                                   WINDOW_LEVEL_EX) &&
	       freerdp_settings_set_uint32(s, FreeRDP_RemoteAppNumIconCaches, 3) &&
	       freerdp_settings_set_uint32(s, FreeRDP_RemoteAppNumIconCacheEntries, 12);
}

/* The handshake; the desktop is hooked once the client has answered it. */
static BOOL rail_activate(rtPeerContext* c)
{
	rtRail* r = c->m[RT_RAIL];
	if (!r)
		return TRUE;
	/* A reactivation (another size): hooked again, as Windows does. */
	if (r->rail)
		return !r->hooked || hook(c);
	if (!freerdp_settings_get_bool(c->_p.settings, FreeRDP_RemoteApplicationMode) ||
	    !WTSVirtualChannelManagerIsChannelJoined(c->vcm, RAIL_SVC_CHANNEL_NAME))
	{
		rt_say("connection %u: rail: the client asks for a desktop", c->id);
		return TRUE;
	}
	RailServerContext* rail = rail_server_context_new(c->vcm);
	if (!rail)
		return FALSE;
	r->rail = rail;
	rail->custom = c;
	rail->rdpcontext = &c->_p;
	rail->ClientHandshake = on_handshake;
	rail->ClientClientStatus = on_client_status;
	rail->ClientExec = on_exec;
	rail->ClientSysparam = on_sysparam;
	rail->ClientActivate = on_activate;
	rail->ClientSyscommand = on_syscommand;
	rail->ClientWindowMove = on_move;
	rail->ClientSysmenu = on_sysmenu;
	rail->ClientGetAppidReq = on_get_app_id;
	r->started = rail->Start(rail) == CHANNEL_RC_OK;
	const RAIL_HANDSHAKE_EX_ORDER hello = {
		0x4A65, TS_RAIL_ORDER_HANDSHAKE_EX_FLAGS_EXTENDED_SPI_SUPPORTED
	};
	rail_server_set_handshake_ex_flags(rail, hello.railHandshakeFlags);
	const BOOL ok = r->started && rail->ServerHandshakeEx(rail, &hello) == CHANNEL_RC_OK;
	rt_say("connection %u: rail: handshake %s", c->id, ok ? "sent" : "failed");
	return ok;
}

static BOOL rail_poll(rtPeerContext* c)
{
	rtRail* r = c->m[RT_RAIL];
	while (r && r->rail && !c->closing)
	{
		rtRailEvent ev;
		EnterCriticalSection(&r->lock);
		const BOOL any = r->queued > 0;
		if (any)
		{
			ev = r->queue[0];
			r->queued--;
			memmove(&r->queue[0], &r->queue[1], r->queued * sizeof(ev));
		}
		LeaveCriticalSection(&r->lock);
		if (!any)
			break;
		if (!follow(c, &ev))
			return FALSE;
	}
	return TRUE;
}

static BOOL cmd_window(rtPeerContext* c, const char* args)
{
	unsigned id = 0, w = 0, h = 0, owner = 0;
	int x = 0, y = 0, used = 0;
	char colour[7] = { 0 };
	if (sscanf(args, "%u %d,%d %ux%u %6[0-9A-Fa-f]%n", &id, &x, &y, &w, &h, colour, &used) != 6)
		return FALSE;
	const char* p = args + used;
	p += strspn(p, " ");
	UINT32 style = 0, ex_style = 0;
	if (strncmp(p, "popup", 5) == 0)
	{
		style = WS_VISIBLE | WS_POPUP | WS_BORDER | WS_CLIPSIBLINGS;
		ex_style = WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
		p += 5;
	}
	else if (strncmp(p, "shadow", 6) == 0)
	{
		style = WS_VISIBLE | WS_POPUP;
		ex_style = WS_EX_TOOLWINDOW | WS_EX_LAYERED;
		p += 6;
	}
	else if (strncmp(p, "dialog", 6) == 0)
	{
		style = WS_VISIBLE | WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPSIBLINGS;
		ex_style = WS_EX_DLGMODALFRAME | WS_EX_WINDOWEDGE;
		p += 6;
	}
	else if (strncmp(p, "bare", 4) == 0)
	{
		style = WS_POPUP | WS_SYSMENU;
		p += 4;
	}
	else if (strncmp(p, "snapbar", 7) == 0)
	{
		style = WS_POPUP;
		ex_style = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED;
		p += 7;
	}
	else if (strncmp(p, "main", 4) == 0)
		p += 4;
	p += strspn(p, " ");
	if (sscanf(p, "owner=%u%n", &owner, &used) == 1)
		p += used;
	p += strspn(p, " ");
	EnterCriticalSection(&desk.lock);
	const rtWindow* by = find_window(owner);
	if (!by)
		by = find_window(desk.active);
	const UINT32 process = by ? by->process : 0;
	const char* path = by ? by->path : NULL;
	rtWindow* win = w && h && w <= 8192 && h <= 8192 ? add_window(id, x, y, w, h) : NULL;
	if (win)
	{
		win->process = process;
		win->path = path;
		set_colour(win, colour);
		win->owner = owner;
		const rtWindow* of = owner ? find_window(owner) : NULL;
		if (of && of->dialogs)
		{
			win->word = TRUE;
			win->frame = of->frame;
		}
		if (style)
		{
			win->style = style;
			win->ex_style = ex_style;
		}
		(void)snprintf(win->title, sizeof(win->title), "%s", p);
		/* A menu leaves the focus where it is. */
		if (!(ex_style & WS_EX_TOOLWINDOW))
			desk.active = id;
	}
	LeaveCriticalSection(&desk.lock);
	const BOOL ok = win && tell_window(c, id, TRUE, ALL_FIELDS);
	rt_say("connection %u: rail: window %u %s", c->id, id, ok ? "created" : "not created");
	return TRUE;
}

static BOOL cmd_windows(rtPeerContext* c)
{
	char line[900] = { 0 };
	size_t at = 0;
	EnterCriticalSection(&desk.lock);
	for (size_t i = 0; i < desk.count && at < sizeof(line) - 80; i++)
	{
		const rtWindow* w = &desk.w[i];
		const int n = snprintf(line + at, sizeof(line) - at, " %" PRIu32 "=%" PRId32 ",%" PRId32
		                                                     " %" PRIu32 "x%" PRIu32 " %s%s;",
		                       w->id, w->x, w->y, w->w, w->h, show_name(w->show),
		                       w->id == desk.active ? " active" : "");
		at += n > 0 ? (size_t)n : 0;
	}
	LeaveCriticalSection(&desk.lock);
	rt_say("connection %u: rail: windows%s", c->id, at ? line : " none");
	return TRUE;
}

/* The commands on a window that is there, `id` read already. TRUE: it was one. */
static BOOL cmd_on_window(rtPeerContext* c, const char* what, UINT32 id, const char* rest)
{
	rtRail* r = c->m[RT_RAIL];
	int x = 0, y = 0;
	unsigned w = 0, h = 0, w2 = 0, h2 = 0;
	BOOL ok = FALSE;
	if (strcmp(what, "rect") == 0 && sscanf(rest, "%d,%d %ux%u", &x, &y, &w, &h) == 4 && w && h)
	{
		EnterCriticalSection(&desk.lock);
		rtWindow* win = find_window(id);
		win->x = x;
		win->y = y;
		win->w = w;
		win->h = h;
		LeaveCriticalSection(&desk.lock);
		ok = tell_window(c, id, FALSE, RECT_FIELDS);
	}
	else if (strcmp(what, "show") == 0)
	{
		const UINT32 states[] = { WINDOW_SHOW, WINDOW_SHOW_MINIMIZED, WINDOW_SHOW_MAXIMIZED,
			                      WINDOW_HIDE };
		size_t i = 0;
		while (i < 4 && strcmp(rest, show_name(states[i])) != 0)
			i++;
		if (i == 4)
			return FALSE;
		ok = show_window(c, id, states[i]);
	}
	else if (strcmp(what, "restoring") == 0)
	{
		EnterCriticalSection(&desk.lock);
		rtWindow* win = find_window(id);
		win->show = WINDOW_SHOW;
		win->style &= ~(UINT32)WS_MINIMIZE;
		LeaveCriticalSection(&desk.lock);
		ok = tell_window(c, id, FALSE, WINDOW_ORDER_FIELD_STYLE | WINDOW_ORDER_FIELD_SHOW);
	}
	else if (strcmp(what, "style") == 0 && (strcmp(rest, "passing") == 0 || strcmp(rest, "own") == 0))
	{
		EnterCriticalSection(&desk.lock);
		rtWindow told = *find_window(id);
		if (strcmp(rest, "passing") == 0)
		{
			told.style = 0x000B0000;
			told.ex_style = 0;
		}
		ok = begin(c) && send_window(c, &told, FALSE, WINDOW_ORDER_FIELD_STYLE) && end(c);
		LeaveCriticalSection(&desk.lock);
	}
	else if (strcmp(what, "style") == 0 &&
	         (strcmp(rest, "disabled") == 0 || strcmp(rest, "enabled") == 0))
	{
		const UINT32 disabled = 0x08000000; /* WS_DISABLED */
		EnterCriticalSection(&desk.lock);
		rtWindow* win = find_window(id);
		win->style = strcmp(rest, "disabled") == 0 ? win->style | disabled : win->style & ~disabled;
		LeaveCriticalSection(&desk.lock);
		ok = tell_window(c, id, FALSE, WINDOW_ORDER_FIELD_STYLE);
	}
	else if (strcmp(what, "title") == 0)
	{
		EnterCriticalSection(&desk.lock);
		rtWindow* win = find_window(id);
		(void)snprintf(win->title, sizeof(win->title), "%s", rest);
		LeaveCriticalSection(&desk.lock);
		ok = tell_window(c, id, FALSE, WINDOW_ORDER_FIELD_TITLE);
	}
	else if (strcmp(what, "delete") == 0)
		ok = delete_window(c, id);
	else if (strcmp(what, "letters") == 0)
	{
		ok = FALSE;
		for (size_t i = 0; i < MAX_WINDOWS; i++)
			if (r->pictures[i].window == id)
				ok = rt_gfx_window_letters(c, r->pictures[i].surface);
	}
	else if (strcmp(what, "icon") == 0)
	{
		EnterCriticalSection(&desk.lock);
		rtWindow* win = find_window(id);
		win->icons = TRUE;
		ok = begin(c) && send_icons(c, win) && end(c);
		LeaveCriticalSection(&desk.lock);
	}
	else if (strcmp(what, "minmax") == 0 && sscanf(rest, "%ux%u %ux%u", &w, &h, &w2, &h2) == 4)
	{
		RAIL_MINMAXINFO_ORDER o = { 0 };
		o.windowId = id;
		o.maxWidth = o.maxTrackWidth = (INT16)w2;
		o.maxHeight = o.maxTrackHeight = (INT16)h2;
		o.minTrackWidth = (INT16)w;
		o.minTrackHeight = (INT16)h;
		ok = r->rail->ServerMinMaxInfo(r->rail, &o) == CHANNEL_RC_OK;
	}
	else if (strcmp(what, "cloak") == 0 && (strcmp(rest, "on") == 0 || strcmp(rest, "off") == 0))
	{
		const RAIL_CLOAK o = { id, strcmp(rest, "on") == 0 };
		EnterCriticalSection(&desk.lock);
		find_window(id)->cloaked = o.cloak;
		LeaveCriticalSection(&desk.lock);
		ok = r->rail->ServerCloak(r->rail, &o) == CHANNEL_RC_OK && draw_windows(c);
	}
	else if (strcmp(what, "follow") == 0 &&
	         (strcmp(rest, "on") == 0 || strcmp(rest, "off") == 0 || strcmp(rest, "dialogs") == 0))
	{
		EnterCriticalSection(&desk.lock);
		find_window(id)->fixed = strcmp(rest, "off") == 0;
		find_window(id)->dialogs = strcmp(rest, "dialogs") == 0;
		if (strcmp(rest, "on") == 0)
			find_window(id)->word = FALSE;
		LeaveCriticalSection(&desk.lock);
		ok = TRUE;
	}
	else if (strcmp(what, "frame") == 0 && sscanf(rest, "%u", &w) == 1 && w <= 32)
	{
		EnterCriticalSection(&desk.lock);
		find_window(id)->frame = w;
		LeaveCriticalSection(&desk.lock);
		ok = TRUE;
	}
	else if (strcmp(what, "loop") == 0)
	{
		RAIL_LOCALMOVESIZE_ORDER o = { 0 };
		o.windowId = id;
		if (sscanf(rest, "end %d,%d", &x, &y) == 2)
			o.moveSizeType = RAIL_WMSZ_MOVE;
		else if (sscanf(rest, "%u %d,%d", &w, &x, &y) == 3)
		{
			o.isMoveSizeStart = TRUE;
			o.moveSizeType = (UINT16)w;
		}
		else
			return FALSE;
		o.posX = (INT16)x;
		o.posY = (INT16)y;
		EnterCriticalSection(&desk.lock);
		find_window(id)->loop = o.isMoveSizeStart && o.moveSizeType == RAIL_WMSZ_MOVE;
		LeaveCriticalSection(&desk.lock);
		ok = r->rail->ServerLocalMoveSize(r->rail, &o) == CHANNEL_RC_OK;
	}
	else
		return FALSE;
	rt_say("connection %u: rail: %s %" PRIu32 " %s", c->id, what, id, ok ? "sent" : "failed");
	return TRUE;
}

static BOOL rail_command(rtPeerContext* c, const char* line)
{
	rtRail* r = c->m[RT_RAIL];
	char what[16] = { 0 };
	int used = 0;
	unsigned id = 0;
	if (!r || !r->hooked)
	{
		rt_say("connection %u: rail: not a RemoteApp connection (yet)", c->id);
		return TRUE;
	}
	if (sscanf(line, "rail %15s%n", what, &used) != 1)
		used = (int)strlen(line);
	const char* args = line + used;
	args += strspn(args, " ");
	if (strcmp(what, "window") == 0 && cmd_window(c, args))
		return TRUE;
	if (strcmp(line, "rail windows") == 0)
		return cmd_windows(c);
	if (strcmp(what, "deaf") == 0 && (strcmp(args, "on") == 0 || strcmp(args, "off") == 0))
	{
		desk.deaf = strcmp(args, "on") == 0;
		rt_say("connection %u: rail: deaf %s", c->id, args);
		return TRUE;
	}
	if (strcmp(what, "names") == 0 && (strcmp(args, "on") == 0 || strcmp(args, "off") == 0))
	{
		desk.nameless = strcmp(args, "off") == 0;
		rt_say("connection %u: rail: names %s", c->id, args);
		return TRUE;
	}
	if (strcmp(what, "slow") == 0 && sscanf(args, "%u", &id) == 1 && id <= 10000)
	{
		desk.slow = id;
		rt_say("connection %u: rail: slow %u", c->id, id);
		return TRUE;
	}
	if (strcmp(line, "rail desktop other") == 0 || strcmp(line, "rail desktop program") == 0)
	{
		EnterCriticalSection(&desk.lock);
		desk.other_screen = strcmp(args, "other") == 0;
		LeaveCriticalSection(&desk.lock);
		const BOOL ok = hook(c);
		rt_say("connection %u: rail: desktop %s %s", c->id, args, ok ? "sent" : "failed");
		return ok;
	}
	if (strcmp(what, "restart") == 0 && sscanf(args, "%u", &id) == 1)
	{
		end_session();
		desk.deaf = FALSE;
		rt_session(id);
		rt_say("connection %u: rail: restarting, the next session is number %u", c->id, id);
		return FALSE;
	}
	if (sscanf(args, "%u%n", &id, &used) == 1)
	{
		const char* rest = args + used;
		rest += strspn(rest, " ");
		EnterCriticalSection(&desk.lock);
		const BOOL there = find_window(id) != NULL;
		LeaveCriticalSection(&desk.lock);
		if (!there)
		{
			rt_say("connection %u: rail: no window %u", c->id, id);
			return TRUE;
		}
		if (cmd_on_window(c, what, id, rest))
			return TRUE;
	}
	rt_say("connection %u: unknown command \"%s\"", c->id, line);
	return TRUE;
}

static void rail_free(rtPeerContext* c)
{
	rtRail* r = c->m[RT_RAIL];
	if (!r)
		return;
	if (r->rail)
	{
		if (r->started)
			(void)r->rail->Stop(r->rail);
		rail_server_context_free(r->rail);
	}
	DeleteCriticalSection(&r->lock);
	free(r);
	c->m[RT_RAIL] = NULL;
}

const rtModule rt_rail_module = {
	.name = "rail",
	.words = "rail",
	.option = rail_option,
	.init = rail_init,
	.settings = rail_settings,
	.activate = rail_activate,
	.poll = rail_poll,
	.command = rail_command,
	.free = rail_free,
};
