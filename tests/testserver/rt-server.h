/**
 * rt-server's parts (docs/archive/SMOKE-PLAN.md): the connection's context, the log, and the
 * channel modules (rt-clip.c, rt-sound.c, rt-display.c, rt-devices.c, rt-gfx.c,
 * rt-classic.c for classic drawing, and rt-rail.c for RemoteApp), each its own file.
 * Licensed as rt-server.c (Apache-2.0).
 *
 * A module is a table of hooks rt-server.c calls in the connection's own thread, in the
 * order of modules[] (rt-server.c), each optional (NULL):
 *   option     a command-line argument ("--WORD-..."), before any connection: TRUE if
 *              it is the module's
 *   init       the context is made: allocate c->m[slot]
 *   settings   before Initialize: what the server offers (settings, channels)
 *   post_connect  after the Client Info PDU: which static channels the client joined
 *              (WTSVirtualChannelManagerIsChannelJoined) is known
 *   activate   the connection is signed in and shown (also after a reactivation)
 *   poll       each turn of the connection's loop: after a command, a wake (rt_wake),
 *              the client's data or the channel manager's. Dynamic channels open from
 *              here once WTSVirtualChannelManagerGetDrdynvcState says READY. FALSE: the
 *              connection ends
 *   command    a FIFO command whose first word is one of `words` (the whole line, its
 *              "@N " taken off): TRUE handled, else the connection ends. It answers
 *              with its own "connection N: ..." line
 *   free       before the context goes: stop threads, close channels, free c->m[slot];
 *              called even when init failed or never ran (c->m[slot] NULL)
 * Threads of its own (a channel's) touch the connection only through rt_wake and their
 * own state: drawing and sending updates happen in poll or command.
 */
#ifndef RT_SERVER_H
#define RT_SERVER_H

#include <winpr/winpr.h>
#include <winpr/synch.h>
#include <freerdp/freerdp.h>

/* A module's slot in rtPeerContext.m. */
enum
{
	RT_CLIP,
	RT_SOUND,
	RT_DISPLAY,
	RT_DEVICES,
	RT_GFX,
	RT_CLASSIC,
	RT_RAIL,
	RT_MODULES
};

/* A command line, whole: FIFO lines are cut to this. */
#define RT_COMMAND_MAX 1024

typedef struct
{
	rdpContext _p;
	struct rt_codec* codec; /* rt-server.c's drawing */
	HANDLE vcm;
	HANDLE wake;            /* manual reset, reset by the loop: a command for it, or rt_wake */
	BOOL activated;
	BOOL logged_on;
	BOOL closing;          /* Close sent: wait for the client to hang up */
	UINT64 close_deadline; /* GetTickCount64() past which it stops waiting */
	unsigned id;
	UINT32 frame_id;
	UINT32 desktop_scale, device_scale; /* as the client last gave them, in percent */
	volatile BOOL taken_over; /* --single-session: another connection has the session now */
	volatile BOOL output_off; /* the client sent Suppress Output (display updates off) */
	char pending[RT_COMMAND_MAX]; /* a command for this connection (under the lock) */
	void* m[RT_MODULES];          /* each module's own state */
} rtPeerContext;

typedef struct
{
	const char* name;  /* in the log */
	const char* words; /* its commands' first words, space separated */
	BOOL (*option)(const char* arg);
	BOOL (*init)(rtPeerContext* c);
	BOOL (*settings)(rtPeerContext* c, rdpSettings* s);
	BOOL (*post_connect)(rtPeerContext* c);
	BOOL (*activate)(rtPeerContext* c);
	BOOL (*poll)(rtPeerContext* c);
	BOOL (*command)(rtPeerContext* c, const char* line);
	void (*free)(rtPeerContext* c);
} rtModule;

extern const rtModule rt_clip_module;
extern const rtModule rt_sound_module;
extern const rtModule rt_display_module;
extern const rtModule rt_devices_module;
extern const rtModule rt_gfx_module;
extern const rtModule rt_classic_module;
extern const rtModule rt_rail_module;

/* rt-classic.c: whether the connection draws with classic bitmaps, and that drawing of
 * the whole desktop (rt_draw's, when it does). */
BOOL rt_classic_on(rtPeerContext* c);
BOOL rt_classic_draw(rtPeerContext* c);

/* One line on stdout, "rt-server: ...", whole and at once (the smoke scripts read it as it
 * grows), from any thread. Cut at 1000 characters. */
WINPR_ATTR_FORMAT_ARG(1, 2)
void rt_say(WINPR_FORMAT_ARG const char* fmt, ...);

/* The connection's loop takes another turn (polls every module): from any thread. */
void rt_wake(rtPeerContext* c);

/* The desktop drawn again whole, at its size now (after a resize): the connection's
 * thread only. */
BOOL rt_draw(rtPeerContext* c);

/* The client gave this scale (rt-server.c): logged when it is another than before. */
void rt_scale(rtPeerContext* c, UINT32 desktop, UINT32 device);

/* A connection command ("logoff", ...), from the connection's own thread. FALSE: the
 * connection ends. */
BOOL rt_run(rtPeerContext* c, const char* cmd);

/* The number of the session those who sign in from now on get (0: none is told). */
void rt_session(UINT32 id);

/* rt-rail.c: the graphics pipeline was made anew (every surface at the client is gone): the
 * session's windows get theirs again. Nothing on a connection that shows a desktop. */
BOOL rt_rail_draw_anew(rtPeerContext* c);

/* rt-gfx.c: whether the graphics pipeline is up (capabilities confirmed), and the desktop
 * drawn there instead of as surface bits (the connection's thread only). */
BOOL rt_gfx_active(rtPeerContext* c);
BOOL rt_gfx_draw(rtPeerContext* c);

/* rt-gfx.c: a RemoteApp window's own surface, in a frame of its own: made w x h, mapped to
 * the window, and filled with a colour within a border of `border` pixels of half that
 * colour; or deleted. Surface numbers from 2 up are the caller's. */
BOOL rt_gfx_window(rtPeerContext* c, UINT16 surface, UINT32 window, UINT32 w, UINT32 h,
                   const BYTE rgb[3], UINT32 border);
/* Draws on it, in 100,100 to 199,199, what ClearType makes of an upright stroke: orange, black
 * and blue columns at 120 to 122, on white; and a red line one column wide at 160. */
BOOL rt_gfx_window_letters(rtPeerContext* c, UINT16 surface);
BOOL rt_gfx_window_gone(rtPeerContext* c, UINT16 surface);

#endif
