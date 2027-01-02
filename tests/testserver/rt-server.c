/**
 * rt-server: rustytsc's own test server (docs/archive/SMOKE-PLAN.md).
 *
 * Derived from FreeRDP's Test Server, vendor/FreeRDP/server/Sample/sfreerdp.c:
 *
 * Copyright 2011 Marc-Andre Moreau <marcandre.moreau@gmail.com>
 * Copyright 2011 Vic Lee
 * Copyright 2014 Norbert Federa <norbert.federa@thincast.com>
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 *
 * Changed from the Sample: it keeps its listener, one thread per connection and its 0xA0
 * grey desktop (RemoteFX or NSCodec surface bits), and drops the icon, replay, the debug
 * channel, sound, the microphone and the hot keys. It adds sign-in through NLA against a
 * SAM file it writes itself, restricted admin and Remote Credential Guard support, one
 * plain line per event on stdout ("rt-server: ..."), a FIFO of commands, and channel
 * modules of their own files (rt-server.h: the clipboard, sound, the display, the
 * devices, the graphics pipeline and RemoteApp).
 *
 *   rt-server --port=N --cert=FILE --key=FILE [--nla --account=USER:PASSWORD]
 *             [--restricted-admin] [--remote-guard] [--no-logon-info] [--control=FIFO]
 *             [--listen=127.A.B.C] [--session=N] [--single-session] [--log-keys]
 *             [--reconnect-tokens]
 *             [module options]
 *
 * Once a connection is activated it tells the client the user is signed in (Save
 * Session Info, a plain logon notice), as Windows does; not with --no-logon-info. With
 * --session=N the notice names the session, by that number and the user, as Windows' does.
 * With --single-session a connection that signs in takes the session over, as where Windows
 * keeps one session a user: the one that had it is ended with errinfo 5, what the session
 * shows stays.
 * With --reconnect-tokens a connection that signs in is given a token for its session (the
 * auto-reconnect cookie, checked by nobody), as Windows gives one, and a connection that
 * comes with one is logged. "set refuse-tokens on" has such a connection refused before it
 * is signed in, with errinfo 3: as Windows does (seen 2026-12-29) once the user was signed
 * out just as the connection broke. One without a token gets in.
 * It listens on 127.0.0.1 only, or on the loopback address --listen gives (a farm's second
 * computer: a redirection names an address, never a port). --log-keys logs the client's
 * keyboard events, in the Sample server's words (tests/smoke/serverlog.py). With --nla, NLA is the only security offered (no TLS to
 * fall back to), and the account is the only one that signs in. The FIFO takes one
 * command a line:
 *   set nla|restricted-admin|remote-guard|refuse-tokens on|off
 *                                                  for connections accepted afterwards;
 *                                                  answered "control: NAME is on|off"
 *   set session N                                  the session's number from now on (0:
 *                                                  the plain notice); "control: session is N"
 *   logoff | disconnect | errinfo HEX | drop       for the next (or current) signed-in
 *                                                  connection; answered "control: queued
 *                                                  ...", then that connection's line, or
 *                                                  "control: busy: "COMMAND" isn't taken
 *                                                  yet" (one waits at a time: cancel it,
 *                                                  or send this again)
 *   redirect ADDRESS                               as those: a farm's first computer sends
 *                                                  the client on to ADDRESS (at the same
 *                                                  port), with the user and the password it
 *                                                  signed in with
 *   cancel                                         drops a queued command no connection
 *                                                  took; answered "control: cancelled
 *                                                  "COMMAND"" or "control: nothing queued"
 *   WORD ...                                       a module's command (its `words`), for
 *                                                  the next (or current) signed-in
 *                                                  connection, queued as above
 *   @N COMMAND                                     a connection command or a module's, for
 *                                                  connection N only, signed in: answered
 *                                                  "control: queued "COMMAND" for N", or
 *                                                  "control: no signed-in connection N",
 *                                                  or "control: connection N is busy" (it
 *                                                  hasn't taken the one before)
 *   quit                                           the server exits
 * Anything else is answered "control: unknown command ...".
 * The password is never printed: only whether one reached the server.
 */
#include <errno.h>
#include <stdarg.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

#include <winpr/crypto.h>
#include <winpr/winpr.h>
#include <winpr/crt.h>
#include <winpr/ssl.h>
#include <winpr/synch.h>
#include <winpr/sysinfo.h>
#include <winpr/thread.h>
#include <winpr/ntlm.h>
#include <winpr/string.h>
#include <winpr/winsock.h>
#include <winpr/path.h>
#include <winpr/wtsapi.h>

#include <freerdp/freerdp.h>
#include <freerdp/listener.h>
#include <freerdp/settings.h>
#include <freerdp/constants.h>
#include <freerdp/error.h>
#include <freerdp/session.h>
#include <freerdp/redirection.h>
#include <freerdp/codec/rfx.h>
#include <freerdp/codec/nsc.h>
#include <freerdp/codec/color.h>
#include <freerdp/channels/wtsvc.h>
#include <freerdp/channels/channels.h>
#include <freerdp/channels/drdynvc.h>
#include <freerdp/crypto/certificate.h>
#include <freerdp/crypto/privatekey.h>

#include "rt-server.h"

/* How long a connection waits for the client to hang up after its Close. */
#define CLOSE_WAIT_MS 10000

/* The desktop's drawing: RemoteFX or NSCodec surface bits, at the size it was set for. */
struct rt_codec
{
	RFX_CONTEXT* rfx;
	NSC_CONTEXT* nsc;
	wStream* s;
	UINT32 width, height;
};

/* The channel modules, in the order their hooks are called (rt-server.h). */
static const rtModule* const modules[] = { &rt_clip_module, &rt_sound_module,
	                                       &rt_display_module, &rt_devices_module,
	                                       &rt_gfx_module, &rt_classic_module,
	                                       &rt_rail_module };
#define MODULE_COUNT (sizeof(modules) / sizeof(modules[0]))

/* Connections that can take a command of their own (@N): signed in, by id. */
#define MAX_PEERS 64

static struct
{
	const char* cert;
	const char* key;
	char sam[MAX_PATH];
	BOOL nla, restricted_admin, remote_guard, refuse_tokens;
	BOOL no_logon_info; /* these set once, before the listener */
	BOOL log_keys, single_session, tokens;
	char password[128]; /* the account's, for a redirection */
	UINT32 session;     /* its number for the logon notice; under the lock */
	CRITICAL_SECTION lock; /* guards the flags above (set), the pending commands and peers */
	char pending[RT_COMMAND_MAX];
	HANDLE command; /* manual reset: a command waits in `pending` */
	unsigned connections;
	rtPeerContext* peers[MAX_PEERS];
} rt;

void rt_say(const char* fmt, ...)
{
	char line[1000];
	va_list ap;
	va_start(ap, fmt);
	(void)vsnprintf(line, sizeof(line), fmt, ap);
	va_end(ap);
	(void)fprintf(stdout, "rt-server: %s\n", line);
	(void)fflush(stdout);
}
#define say rt_say

void rt_wake(rtPeerContext* c)
{
	(void)SetEvent(c->wake);
}

/* The module whose `words` include the line's first word, or NULL. */
static const rtModule* module_for(const char* line)
{
	const size_t n = strcspn(line, " ");
	for (size_t i = 0; i < MODULE_COUNT; i++)
	{
		const char* w = modules[i]->words;
		while (w && *w)
		{
			const size_t k = strcspn(w, " ");
			if (k == n && n > 0 && strncmp(w, line, n) == 0)
				return modules[i];
			w += k;
			w += strspn(w, " ");
		}
	}
	return NULL;
}

void rt_session(UINT32 id)
{
	EnterCriticalSection(&rt.lock);
	rt.session = id;
	LeaveCriticalSection(&rt.lock);
}

/* A connection command (not a module's): logoff, disconnect, drop, errinfo HEX, redirect
 * ADDRESS. */
static BOOL connection_command(const char* line)
{
	unsigned long code = 0;
	char extra[2] = { 0 };
	if (strncmp(line, "redirect ", 9) == 0)
		return line[9] != '\0' && !strchr(line + 9, ' ');
	return strcmp(line, "logoff") == 0 || strcmp(line, "disconnect") == 0 ||
	       strcmp(line, "drop") == 0 || sscanf(line, "errinfo %lx %1s", &code, extra) == 1;
}

static const char* on_off(BOOL b)
{
	return b ? "on" : "off";
}

/* USER:DOMAIN:LMHASH:NTHASH::: as winpr-hash -f sam writes it (winpr/libwinpr/utils/sam.c
 * SamReadEntry: an empty domain and LM hash are allowed, the NT hash is 32 hex digits).
 * NTOWFv1A needs MD4, which OpenSSL 3 has only in its legacy provider: winpr loads it in
 * winpr_InitializeSSL, so this comes after that. */
static BOOL write_sam(const char* account)
{
	const char* colon = strchr(account, ':');
	if (!colon)
		return FALSE;
	BYTE nt[16] = { 0 };
	const char* pw = colon + 1;
	if (!NTOWFv1A(pw, (UINT32)strlen(pw), nt))
		return FALSE;
	FILE* f = fopen(rt.sam, "w");
	if (!f)
		return FALSE;
	(void)fprintf(f, "%.*s:::", (int)(colon - account), account);
	for (size_t i = 0; i < sizeof(nt); i++)
		(void)fprintf(f, "%02x", nt[i]);
	(void)fprintf(f, ":::\n");
	return fclose(f) == 0;
}

static void rt_context_free(freerdp_peer* client, rdpContext* ctx)
{
	rtPeerContext* c = (rtPeerContext*)ctx;
	WINPR_UNUSED(client);
	if (!c)
		return;
	for (size_t i = MODULE_COUNT; i-- > 0;)
		if (modules[i]->free)
			modules[i]->free(c);
	if (c->codec)
	{
		Stream_Free(c->codec->s, TRUE);
		rfx_context_free(c->codec->rfx);
		nsc_context_free(c->codec->nsc);
		free(c->codec);
	}
	if (c->vcm && c->vcm != INVALID_HANDLE_VALUE)
		WTSCloseServer(c->vcm);
	if (c->wake)
		(void)CloseHandle(c->wake);
}

static BOOL rt_context_new(freerdp_peer* client, rdpContext* ctx)
{
	rtPeerContext* c = (rtPeerContext*)ctx;
	struct rt_codec* k = c->codec = calloc(1, sizeof(*c->codec));
	/* Manual reset, taken back after each wait: winpr has no auto-reset events (it says so,
	 * and leaves one set: the loop would spin). */
	if (!k || !(c->wake = CreateEvent(NULL, TRUE, FALSE, NULL)))
		return FALSE;
	if (!(k->rfx = rfx_context_new_ex(TRUE, freerdp_settings_get_uint32(ctx->settings,
	                                                                     FreeRDP_ThreadingFlags))))
		return FALSE;
	if (!rfx_context_reset(k->rfx, 1024, 768))
		return FALSE;
	k->width = 1024;
	k->height = 768;
	if (!(k->nsc = nsc_context_new()) || !(k->s = Stream_New(NULL, 65536)))
		return FALSE;
	c->vcm = WTSOpenServerA((LPSTR)client->context);
	if (!c->vcm || c->vcm == INVALID_HANDLE_VALUE)
		return FALSE;
	for (size_t i = 0; i < MODULE_COUNT; i++)
		if (modules[i]->init && !modules[i]->init(c))
			return FALSE;
	return TRUE;
}

/* The Sample's background: 0xA0 grey, RemoteFX surface bits or NSCodec, at the desktop's
 * size now. */
BOOL rt_draw(rtPeerContext* ctx)
{
	freerdp_peer* client = ctx->_p.peer;
	rtPeerContext* c = ctx;
	struct rt_codec* k = c->codec;
	rdpSettings* settings = client->context->settings;
	rdpUpdate* update = client->context->update;
	/* With the graphics pipeline up, the desktop is its surface (rt-gfx.c); else classic
	 * bitmaps, when the connection draws that way (rt-classic.c). */
	if (rt_gfx_active(c))
		return rt_gfx_draw(c);
	if (rt_classic_on(c))
		return rt_classic_draw(c);
	const UINT32 w = freerdp_settings_get_uint32(settings, FreeRDP_DesktopWidth);
	const UINT32 h = freerdp_settings_get_uint32(settings, FreeRDP_DesktopHeight);
	if (w != k->width || h != k->height)
	{
		if (!rfx_context_reset(k->rfx, w, h))
			return FALSE;
		k->width = w;
		k->height = h;
	}
	const UINT32 fmt = PIXEL_FORMAT_RGB24;
	const size_t bpp = FreeRDPGetBytesPerPixel(fmt);
	SURFACE_BITS_COMMAND cmd = { 0 };
	SURFACE_FRAME_MARKER fm = { 0 };
	BOOL ok = FALSE;
	BYTE* rgb = malloc(bpp * w * h);
	if (!rgb)
		return FALSE;
	memset(rgb, 0xA0, bpp * w * h);
	Stream_ResetPosition(k->s);
	if (freerdp_settings_get_bool(settings, FreeRDP_RemoteFxCodec) &&
	    (freerdp_settings_get_uint32(settings, FreeRDP_SurfaceCommandsSupported) &
	     SURFCMDS_STREAM_SURFACE_BITS))
	{
		RFX_RECT r = { 0, 0, (UINT16)w, (UINT16)h };
		rfx_context_set_pixel_format(k->rfx, fmt);
		if (!rfx_compose_message(k->rfx, k->s, &r, 1, rgb, w, h, (UINT32)(bpp * w)))
			goto out;
		cmd.bmp.codecID = (UINT16)freerdp_settings_get_uint32(settings, FreeRDP_RemoteFxCodecId);
		cmd.cmdType = CMDTYPE_STREAM_SURFACE_BITS;
	}
	else
	{
		if (!nsc_context_set_parameters(k->nsc, NSC_COLOR_FORMAT, fmt) ||
		    !nsc_compose_message(k->nsc, k->s, rgb, w, h, (UINT32)(bpp * w)))
			goto out;
		cmd.bmp.codecID = (UINT16)freerdp_settings_get_uint32(settings, FreeRDP_NSCodecId);
		cmd.cmdType = CMDTYPE_SET_SURFACE_BITS;
	}
	cmd.destRight = (UINT16)w;
	cmd.destBottom = (UINT16)h;
	cmd.bmp.bpp = 32;
	cmd.bmp.width = (UINT16)w;
	cmd.bmp.height = (UINT16)h;
	cmd.bmp.bitmapDataLength = (UINT32)Stream_GetPosition(k->s);
	cmd.bmp.bitmapData = Stream_Buffer(k->s);
	fm.frameAction = SURFACECMD_FRAMEACTION_BEGIN;
	fm.frameId = c->frame_id;
	ok = update->SurfaceFrameMarker(update->context, &fm) && update->SurfaceBits(update->context, &cmd);
	fm.frameAction = SURFACECMD_FRAMEACTION_END;
	ok = ok && update->SurfaceFrameMarker(update->context, &fm);
	c->frame_id++;
out:
	free(rgb);
	return ok;
}

static const char* password_state(rdpSettings* s)
{
	const char* pw = freerdp_settings_get_string(s, FreeRDP_Password);
	return (pw && *pw) ? "present" : "none";
}

/* Right after NLA (peer.c, CONNECTION_STATE_NEGO), with the TSCredentials the client
 * delegated in the settings (nla.c nla_read_ts_credentials). Never the password itself. */
static BOOL rt_logon(freerdp_peer* client, const SEC_WINNT_AUTH_IDENTITY* identity, BOOL automatic)
{
	rtPeerContext* c = (rtPeerContext*)client->context;
	rdpSettings* s = client->context->settings;
	const char* user = freerdp_settings_get_string(s, FreeRDP_Username);
	const char* domain = freerdp_settings_get_string(s, FreeRDP_Domain);
	WINPR_UNUSED(identity);
	c->logged_on = TRUE;
	say("connection %u: logon nla=%s user=\"%s\" domain=\"%s\" password=%s", c->id,
	    automatic ? "yes" : "no", user ? user : "", domain ? domain : "",
	    (strcmp(password_state(s), "present") == 0) ? "delegated" : "none");
	return TRUE;
}

void rt_scale(rtPeerContext* c, UINT32 desktop, UINT32 device)
{
	if (desktop == c->desktop_scale && device == c->device_scale)
		return;
	c->desktop_scale = desktop;
	c->device_scale = device;
	say("connection %u: scale %" PRIu32 " %%, device %" PRIu32 " %%", c->id, desktop, device);
}

/* The client's information has come, the handshake goes on from here: a connection that comes
 * with the token of an earlier one's session is refused now, if any is, and told why (Windows
 * does it at the same point). */
static BOOL rt_capabilities(freerdp_peer* client)
{
	rtPeerContext* c = (rtPeerContext*)client->context;
	const ARC_CS_PRIVATE_PACKET* token =
	    freerdp_settings_get_pointer(c->_p.settings, FreeRDP_ClientAutoReconnectCookie);
	if (!rt.tokens || !token || token->cbLen == 0)
		return TRUE;
	EnterCriticalSection(&rt.lock);
	const BOOL refuse = rt.refuse_tokens;
	LeaveCriticalSection(&rt.lock);
	say("connection %u: comes with the token of session %" PRIu32 "%s", c->id, token->logonId,
	    refuse ? ": refused (errinfo 3)" : "");
	if (!refuse)
		return TRUE;
	freerdp_set_error_info(c->_p.rdp, ERRINFO_IDLE_TIMEOUT);
	if (!freerdp_send_error_info(c->_p.rdp))
		say("connection %u: sending errinfo failed", c->id);
	return FALSE;
}

/* After the Client Info PDU, which carries a password too unless the client leaves it
 * out (info.c: restricted admin and Remote Guard do). */
static BOOL rt_post_connect(freerdp_peer* client)
{
	rtPeerContext* c = (rtPeerContext*)client->context;
	rdpSettings* s = client->context->settings;
	say("connection %u: post-connect console=%s session-id=%" PRIu32 " desktop=%" PRIu32
	    "x%" PRIu32 " monitors=%" PRIu32 " autologon=%s password=%s",
	    c->id, freerdp_settings_get_bool(s, FreeRDP_ConsoleSession) ? "yes" : "no",
	    freerdp_settings_get_uint32(s, FreeRDP_RedirectedSessionId),
	    freerdp_settings_get_uint32(s, FreeRDP_DesktopWidth),
	    freerdp_settings_get_uint32(s, FreeRDP_DesktopHeight),
	    freerdp_settings_get_uint32(s, FreeRDP_MonitorCount),
	    freerdp_settings_get_bool(s, FreeRDP_AutoLogonEnabled) ? "yes" : "no", password_state(s));
	rt_scale(c, freerdp_settings_get_uint32(s, FreeRDP_DesktopScaleFactor),
	         freerdp_settings_get_uint32(s, FreeRDP_DeviceScaleFactor));
	for (size_t i = 0; i < MODULE_COUNT; i++)
		if (modules[i]->post_connect && !modules[i]->post_connect(c))
			return FALSE;
	return TRUE;
}

static BOOL rt_activate(freerdp_peer* client)
{
	rtPeerContext* c = (rtPeerContext*)client->context;
	EnterCriticalSection(&rt.lock);
	for (size_t i = 0; i < MAX_PEERS && rt.single_session && !c->activated; i++)
		if (rt.peers[i] && rt.peers[i] != c && rt.peers[i]->activated)
		{
			rt.peers[i]->taken_over = TRUE;
			rt_wake(rt.peers[i]);
		}
	c->activated = TRUE;
	LeaveCriticalSection(&rt.lock);
	say("connection %u: activated", c->id);
	if (!rt_draw(c))
		return FALSE;
	/* Signed in: without NLA, the client learns from this that its password worked. */
	if (!rt.no_logon_info)
	{
		rdpUpdate* update = client->context->update;
		EnterCriticalSection(&rt.lock);
		logon_info info = { rt.session, NULL, NULL };
		LeaveCriticalSection(&rt.lock);
		const char* user = freerdp_settings_get_string(client->context->settings, FreeRDP_Username);
		char name[128] = { 0 }, domain[] = "RT-SERVER";
		(void)snprintf(name, sizeof(name), "%s", user ? user : "");
		info.username = name;
		info.domain = domain;
		if (!update->SaveSessionInfo ||
		    !update->SaveSessionInfo(client->context,
		                             info.sessionId ? INFO_TYPE_LOGON_LONG : INFO_TYPE_LOGON_PLAIN_NOTIFY,
		                             info.sessionId ? &info : NULL))
			say("connection %u: sending the logon notice failed", c->id);
		else if (info.sessionId)
			say("connection %u: logon notice sent, session %" PRIu32, c->id, info.sessionId);
		else
			say("connection %u: logon notice sent", c->id);
		if (rt.tokens)
		{
			logon_info_ex ex = { 0 };
			ex.haveCookie = TRUE;
			ex.LogonId = info.sessionId;
			(void)winpr_RAND(ex.ArcRandomBits, sizeof(ex.ArcRandomBits));
			if (!update->SaveSessionInfo ||
			    !update->SaveSessionInfo(client->context, INFO_TYPE_LOGON_EXTENDED_INF, &ex))
				say("connection %u: sending the reconnect token failed", c->id);
		}
	}
	for (size_t i = 0; i < MODULE_COUNT; i++)
		if (modules[i]->activate && !modules[i]->activate(c))
			return FALSE;
	return TRUE;
}

/* Set on the server's side (else these PDUs would be echoed to the client): logged, for
 * the cases that minimise or cover the window. */
static BOOL rt_refresh_rect(rdpContext* context, BYTE count, const RECTANGLE_16* areas)
{
	WINPR_UNUSED(areas);
	say("connection %u: refresh-rect %u areas", ((rtPeerContext*)context)->id, (unsigned)count);
	return TRUE;
}

static BOOL rt_suppress_output(rdpContext* context, BYTE allow, const RECTANGLE_16* area)
{
	WINPR_UNUSED(area);
	/* Kept for rt-gfx.c's play, which stops drawing meanwhile as Windows does. */
	((rtPeerContext*)context)->output_off = !allow;
	say("connection %u: suppress-output allow=%u", ((rtPeerContext*)context)->id, (unsigned)allow);
	return TRUE;
}

/* --log-keys, in the Sample's words (set before the channels' own hooks run). */
static BOOL rt_keyboard(rdpInput* input, UINT16 flags, UINT8 code)
{
	say("connection %u: Client sent a keyboard event (flags:0x%04X code:0x%04X)",
	    ((rtPeerContext*)input->context)->id, (unsigned)flags, (unsigned)code);
	return TRUE;
}

static BOOL rt_unicode(rdpInput* input, UINT16 flags, UINT16 code)
{
	say("connection %u: Client sent a unicode keyboard event (flags:0x%04X code:0x%04X)",
	    ((rtPeerContext*)input->context)->id, (unsigned)flags, (unsigned)code);
	return TRUE;
}

static BOOL rt_synchronize(rdpInput* input, UINT32 flags)
{
	say("connection %u: Client sent a synchronize event (flags:0x%" PRIX32 ")",
	    ((rtPeerContext*)input->context)->id, flags);
	return TRUE;
}

/* As a farm's broker does: the client goes to `address` with the credentials it signed in
 * with here (the password as Windows writes it: UTF-16 with its end). */
static BOOL send_redirection(freerdp_peer* client, const char* address)
{
	const char* user = freerdp_settings_get_string(client->context->settings, FreeRDP_Username);
	const UINT32 flags = LB_TARGET_NET_ADDRESS | LB_USERNAME | LB_PASSWORD | LB_DONTSTOREUSERNAME;
	size_t chars = 0;
	WCHAR* password = ConvertUtf8ToWCharAlloc(rt.password, &chars);
	rdpRedirection* r = redirection_new();
	UINT32 missing = 0;
	const BOOL ok = user && password && r && redirection_set_flags(r, flags) &&
	                redirection_set_string_option(r, LB_TARGET_NET_ADDRESS, address) &&
	                redirection_set_string_option(r, LB_USERNAME, user) &&
	                redirection_set_byte_option(r, LB_PASSWORD, (const BYTE*)password,
	                                            (chars + 1) * sizeof(WCHAR)) &&
	                redirection_settings_are_valid(r, &missing) &&
	                client->SendServerRedirection(client, r);
	redirection_free(r);
	free(password);
	return ok;
}

/* A command from the FIFO, in the peer's own thread. FALSE: the peer's loop ends. */
static BOOL run_command(freerdp_peer* client, const char* cmd)
{
	rtPeerContext* c = (rtPeerContext*)client->context;
	unsigned long code = 0;
	const rtModule* m = module_for(cmd);
	if (m)
		return m->command ? m->command(c, cmd) : TRUE;
	if (strcmp(cmd, "drop") == 0)
	{
		say("connection %u: drop", c->id);
		return FALSE; /* the loop's end disconnects without a PDU */
	}
	if (strncmp(cmd, "redirect ", 9) == 0)
	{
		/* The client hangs up to connect there. */
		const BOOL sent = send_redirection(client, cmd + 9);
		say("connection %u: redirection to %s %s", c->id, cmd + 9, sent ? "sent" : "failed");
		c->closing = sent;
		c->close_deadline = GetTickCount64() + CLOSE_WAIT_MS;
		EnterCriticalSection(&rt.lock);
		c->activated = c->activated && !sent;
		LeaveCriticalSection(&rt.lock);
		return TRUE;
	}
	if (strcmp(cmd, "logoff") == 0)
		code = ERRINFO_LOGOFF_BY_USER;
	else if (strcmp(cmd, "disconnect") != 0 && sscanf(cmd, "errinfo %lx", &code) != 1)
	{
		say("connection %u: unknown command \"%s\"", c->id, cmd);
		return TRUE;
	}
	if (code)
	{
		/* Sent here, not by Close: Close sends it only when the client announced
		 * RNS_UD_CS_SUPPORT_ERRINFO_PDU (peer.c), which FreeRDP's client never does. */
		freerdp_set_error_info(client->context->rdp, (UINT32)code);
		if (!freerdp_send_error_info(client->context->rdp))
			say("connection %u: sending errinfo failed", c->id);
	}
	const BOOL closed = client->Close(client); /* Deactivate All, then the ultimatum */
	say("connection %u: %s (errinfo 0x%08lX), close %s", c->id, cmd, code,
	    closed ? "sent" : "failed");
	/* Not our hang-up: closing with the client's data unread sends a reset, which can
	 * drop the PDUs just written. The client hangs up (as after the Sample's 'x'). */
	c->closing = closed;
	c->close_deadline = GetTickCount64() + CLOSE_WAIT_MS;
	EnterCriticalSection(&rt.lock);
	c->activated = FALSE;
	LeaveCriticalSection(&rt.lock);
	return closed;
}

BOOL rt_run(rtPeerContext* c, const char* cmd)
{
	return run_command(c->_p.peer, cmd);
}

/* Whether the channel manager may open drdynvc (on its first call allowed to): only once
 * the client joined it and the connection is shown, as FreeRDP's shadow server does. Tried
 * before the join, the opening fails for good, and no dynamic channel ever opens. */
static BOOL dvc_may_open(rtPeerContext* c)
{
	return c->activated && WTSVirtualChannelManagerIsChannelJoined(c->vcm, DRDYNVC_SVC_CHANNEL_NAME);
}

static DWORD WINAPI peer_main(LPVOID arg)
{
	freerdp_peer* client = arg;
	client->ContextSize = sizeof(rtPeerContext);
	client->ContextNew = rt_context_new;
	client->ContextFree = rt_context_free;
	if (!freerdp_peer_context_new(client))
	{
		freerdp_peer_free(client);
		return 0;
	}
	rtPeerContext* c = (rtPeerContext*)client->context;
	rdpSettings* s = client->context->settings;
	EnterCriticalSection(&rt.lock);
	c->id = ++rt.connections;
	const BOOL nla = rt.nla, ra = rt.restricted_admin, rcg = rt.remote_guard;
	BOOL listed = FALSE;
	for (size_t i = 0; i < MAX_PEERS && !listed; i++)
		if (!rt.peers[i])
		{
			rt.peers[i] = c;
			listed = TRUE;
		}
	LeaveCriticalSection(&rt.lock);
	say("connection %u: from %s (nla=%s restricted-admin=%s remote-guard=%s)", c->id,
	    client->hostname, on_off(nla), on_off(ra), on_off(rcg));

	rdpPrivateKey* key = freerdp_key_new_from_file_enc(rt.key, NULL);
	rdpCertificate* cert = freerdp_certificate_new_from_file(rt.cert);
	if (!key || !cert || !freerdp_settings_set_pointer_len(s, FreeRDP_RdpServerRsaKey, key, 1) ||
	    !freerdp_settings_set_pointer_len(s, FreeRDP_RdpServerCertificate, cert, 1))
		goto fail;
	/* NLA only with --nla (no TLS to fall back to), else TLS as the Sample. Read by
	 * Initialize (peer.c), so set before it. */
	if (!freerdp_settings_set_bool(s, FreeRDP_RdpSecurity, FALSE) ||
	    !freerdp_settings_set_bool(s, FreeRDP_TlsSecurity, !nla) ||
	    !freerdp_settings_set_bool(s, FreeRDP_NlaSecurity, nla) ||
	    !freerdp_settings_set_bool(s, FreeRDP_ExtSecurity, FALSE) ||
	    (nla && !freerdp_settings_set_string(s, FreeRDP_NtlmSamFile, rt.sam)) ||
	    !freerdp_settings_set_bool(s, FreeRDP_RestrictedAdminModeSupported, ra) ||
	    !freerdp_settings_set_bool(s, FreeRDP_RemoteCredentialGuard, rcg) ||
	    !freerdp_settings_set_bool(s, FreeRDP_RemoteFxCodec, TRUE) ||
	    !freerdp_settings_set_bool(s, FreeRDP_NSCodec, TRUE) ||
	    !freerdp_settings_set_uint32(s, FreeRDP_ColorDepth, 32) ||
	    !freerdp_settings_set_bool(s, FreeRDP_SuppressOutput, TRUE) ||
	    !freerdp_settings_set_bool(s, FreeRDP_RefreshRect, TRUE) ||
	    !freerdp_settings_set_uint32(s, FreeRDP_MultifragMaxRequestSize, 0xFFFFFF) ||
	    /* No RDP-UDP tunnel offered (peer.c asks for one when this is on, the default):
	     * the client would spend 3 s on each sign-in waiting for one that never opens. */
	    !freerdp_settings_set_bool(s, FreeRDP_SupportMultitransport, FALSE))
		goto fail;
	for (size_t i = 0; i < MODULE_COUNT; i++)
		if (modules[i]->settings && !modules[i]->settings(c, s))
			goto fail;
	client->Logon = rt_logon;
	client->Capabilities = rt_capabilities;
	client->PostConnect = rt_post_connect;
	client->Activate = rt_activate;
	client->context->update->RefreshRect = rt_refresh_rect;
	client->context->update->SuppressOutput = rt_suppress_output;
	if (rt.log_keys)
	{
		client->context->input->KeyboardEvent = rt_keyboard;
		client->context->input->UnicodeKeyboardEvent = rt_unicode;
		client->context->input->SynchronizeEvent = rt_synchronize;
	}
	if (!client->Initialize(client))
		goto fail;

	BOOL hung_up = FALSE, timed_out = FALSE;
	for (;;)
	{
		HANDLE handles[MAXIMUM_WAIT_OBJECTS] = { 0 };
		DWORD count = client->GetEventHandles(client, handles, 32);
		if (count == 0)
			break;
		handles[count++] = WTSVirtualChannelManagerGetEventHandle(c->vcm);
		handles[count++] = c->wake;
		/* Only a signed-in connection waits on commands (the event stays set until one
		 * takes it: another connection, still signing in, would spin on it). */
		if (c->activated)
			handles[count++] = rt.command;
		DWORD timeout = INFINITE;
		if (c->closing)
		{
			const UINT64 now = GetTickCount64();
			timeout = now >= c->close_deadline ? 0 : (DWORD)(c->close_deadline - now);
		}
		const DWORD status = WaitForMultipleObjects(count, handles, FALSE, timeout);
		if (status == WAIT_FAILED)
			break;
		/* Taken: what woke it is read below (the pending command, the modules' poll). */
		(void)ResetEvent(c->wake);
		if (status == WAIT_TIMEOUT)
		{
			timed_out = TRUE;
			say("connection %u: the client didn't hang up within %d s of the close", c->id,
			    CLOSE_WAIT_MS / 1000);
			break;
		}
		if (!client->CheckFileDescriptor(client) ||
		    !WTSVirtualChannelManagerCheckFileDescriptorEx(c->vcm, dvc_may_open(c)))
		{
			hung_up = c->closing;
			break;
		}
		if (c->activated && WaitForSingleObject(rt.command, 0) == WAIT_OBJECT_0)
		{
			char cmd[sizeof(rt.pending)] = { 0 };
			EnterCriticalSection(&rt.lock);
			strncpy(cmd, rt.pending, sizeof(cmd) - 1);
			rt.pending[0] = '\0';
			(void)ResetEvent(rt.command);
			LeaveCriticalSection(&rt.lock);
			/* Empty: another connection took it first. */
			if (cmd[0] && !run_command(client, cmd))
				break;
		}
		if (c->taken_over && !c->closing)
		{
			c->taken_over = FALSE;
			say("connection %u: another connection takes the session over", c->id);
			if (!run_command(client, "errinfo 5"))
				break;
		}
		/* A command for this connection only (@N). */
		char own[RT_COMMAND_MAX] = { 0 };
		EnterCriticalSection(&rt.lock);
		strncpy(own, c->pending, sizeof(own) - 1);
		c->pending[0] = '\0';
		LeaveCriticalSection(&rt.lock);
		if (own[0] && !run_command(client, own))
			break;
		BOOL ok = TRUE;
		for (size_t i = 0; i < MODULE_COUNT && ok; i++)
			if (modules[i]->poll && !c->closing)
				ok = modules[i]->poll(c);
		if (!ok)
			break;
	}
	say("connection %u: ended (signed in: %s%s)", c->id, c->logged_on ? "yes" : "no",
	    hung_up ? ", the client hung up after the close"
	            : (c->closing && !timed_out ? ", not by the client's hang-up" : ""));
	client->Disconnect(client);
fail:
	/* Off the list first: the control thread no longer reaches it. */
	EnterCriticalSection(&rt.lock);
	for (size_t i = 0; i < MAX_PEERS; i++)
		if (rt.peers[i] == c)
			rt.peers[i] = NULL;
	c->activated = FALSE;
	LeaveCriticalSection(&rt.lock);
	freerdp_peer_context_free(client);
	freerdp_peer_free(client);
	return 0;
}

/* The FIFO: one command a line. Opened read-write, so it never reads end-of-file when a
 * writer closes. Each line is answered once it took effect (set) or was queued. */
static DWORD WINAPI control_main(LPVOID arg)
{
	FILE* f = fopen((const char*)arg, "r+");
	char line[RT_COMMAND_MAX + 16];
	if (!f)
	{
		say("control: can't open %s", (const char*)arg);
		return 0;
	}
	while (fgets(line, sizeof(line), f))
	{
		/* Longer than the buffer: the rest of it goes too, not read as a line of its own. */
		if (!strchr(line, '\n') && !feof(f))
		{
			int ch;
			while ((ch = fgetc(f)) != EOF && ch != '\n')
				;
			say("control: too long a command (%u characters at most)", RT_COMMAND_MAX - 1);
			continue;
		}
		line[strcspn(line, "\r\n")] = '\0';
		char what[32] = { 0 }, value[8] = { 0 }, extra[2] = { 0 };
		unsigned target = 0;
		int used = 0;
		if (strcmp(line, "quit") == 0)
		{
			say("control: quitting");
			_exit(0);
		}
		if (sscanf(line, "set session %u %1s", &target, extra) == 1)
		{
			rt_session(target);
			say("control: session is %u", target);
			continue;
		}
		if (sscanf(line, "set %31s %7s %1s", what, value, extra) == 2)
		{
			const BOOL on = strcmp(value, "on") == 0;
			BOOL* flag = NULL;
			if (strcmp(what, "nla") == 0)
				flag = &rt.nla;
			else if (strcmp(what, "restricted-admin") == 0)
				flag = &rt.restricted_admin;
			else if (strcmp(what, "remote-guard") == 0)
				flag = &rt.remote_guard;
			else if (strcmp(what, "refuse-tokens") == 0)
				flag = &rt.refuse_tokens;
			if (!flag || (!on && strcmp(value, "off") != 0))
			{
				say("control: unknown command \"%s\"", line);
				continue;
			}
			EnterCriticalSection(&rt.lock);
			*flag = on;
			LeaveCriticalSection(&rt.lock);
			say("control: %s is %s", what, on_off(on));
			continue;
		}
		if (strcmp(line, "cancel") == 0)
		{
			char was[sizeof(rt.pending)] = { 0 };
			EnterCriticalSection(&rt.lock);
			strncpy(was, rt.pending, sizeof(was) - 1);
			rt.pending[0] = '\0';
			(void)ResetEvent(rt.command);
			LeaveCriticalSection(&rt.lock);
			if (was[0])
				say("control: cancelled \"%s\"", was);
			else
				say("control: nothing queued");
			continue;
		}
		/* @N COMMAND: for connection N only. */
		const char* cmd = line;
		if (line[0] == '@' && sscanf(line, "@%u %n", &target, &used) == 1 && used > 0)
			cmd = line + used;
		if (!connection_command(cmd) && !module_for(cmd))
		{
			say("control: unknown command \"%s\"", line);
			continue;
		}
		if (strlen(cmd) >= RT_COMMAND_MAX)
		{
			say("control: too long a command (%u characters at most)", RT_COMMAND_MAX - 1);
			continue;
		}
		if (target)
		{
			rtPeerContext* to = NULL;
			BOOL busy = FALSE;
			EnterCriticalSection(&rt.lock);
			for (size_t i = 0; i < MAX_PEERS && !to; i++)
				if (rt.peers[i] && rt.peers[i]->id == target && rt.peers[i]->activated)
					to = rt.peers[i];
			if (to && to->pending[0])
				busy = TRUE;
			else if (to)
			{
				strncpy(to->pending, cmd, sizeof(to->pending) - 1);
				rt_wake(to);
			}
			LeaveCriticalSection(&rt.lock);
			if (busy)
				say("control: connection %u is busy", target);
			else if (to)
				say("control: queued \"%s\" for %u", cmd, target);
			else
				say("control: no signed-in connection %u", target);
			continue;
		}
		/* One waits at a time: it was answered "queued", so it isn't written over. */
		char waiting[sizeof(rt.pending)] = { 0 };
		EnterCriticalSection(&rt.lock);
		strncpy(waiting, rt.pending, sizeof(waiting) - 1);
		if (!waiting[0])
		{
			strncpy(rt.pending, line, sizeof(rt.pending) - 1);
			(void)SetEvent(rt.command);
		}
		LeaveCriticalSection(&rt.lock);
		if (waiting[0])
			say("control: busy: \"%s\" isn't taken yet", waiting);
		else
			say("control: queued \"%s\"", line);
	}
	return 0;
}

static BOOL peer_accepted(freerdp_listener* instance, freerdp_peer* client)
{
	WINPR_UNUSED(instance);
	HANDLE t = CreateThread(NULL, 0, peer_main, client, 0, NULL);
	if (!t)
		return FALSE;
	(void)CloseHandle(t);
	return TRUE;
}

int main(int argc, char* argv[])
{
	long port = 0;
	const char* account = NULL;
	const char* control = NULL;
	const char* address = "127.0.0.1";
	for (int i = 1; i < argc; i++)
	{
		const char* a = argv[i];
		if (strncmp(a, "--port=", 7) == 0)
			port = strtol(a + 7, NULL, 10);
		else if (strncmp(a, "--cert=", 7) == 0)
			rt.cert = a + 7;
		else if (strncmp(a, "--key=", 6) == 0)
			rt.key = a + 6;
		else if (strncmp(a, "--account=", 10) == 0)
			account = a + 10;
		else if (strncmp(a, "--control=", 10) == 0)
			control = a + 10;
		else if (strcmp(a, "--nla") == 0)
			rt.nla = TRUE;
		else if (strcmp(a, "--restricted-admin") == 0)
			rt.restricted_admin = TRUE;
		else if (strcmp(a, "--remote-guard") == 0)
			rt.remote_guard = TRUE;
		else if (strcmp(a, "--no-logon-info") == 0)
			rt.no_logon_info = TRUE;
		else if (strcmp(a, "--single-session") == 0)
			rt.single_session = TRUE;
		else if (strcmp(a, "--log-keys") == 0)
			rt.log_keys = TRUE;
		else if (strcmp(a, "--reconnect-tokens") == 0)
			rt.tokens = TRUE;
		else if (strncmp(a, "--session=", 10) == 0)
			rt.session = (UINT32)strtoul(a + 10, NULL, 10);
		/* Loopback only, whichever. */
		else if (strncmp(a, "--listen=127.", 13) == 0)
			address = a + 9;
		else
		{
			BOOL taken = FALSE;
			for (size_t m = 0; m < MODULE_COUNT && !taken; m++)
				taken = modules[m]->option && modules[m]->option(a);
			if (taken)
				continue;
			(void)fprintf(stderr, "rt-server: unknown argument %s\n", a);
			return 2;
		}
	}
	if (port < 1 || port > 65535 || !rt.cert || !rt.key || (rt.nla && !account))
	{
		(void)fprintf(stderr, "usage: rt-server --port=N --cert=FILE --key=FILE [--nla "
		                      "--account=USER:PASSWORD] [--restricted-admin] [--remote-guard] "
		                      "[--no-logon-info] [--control=FIFO] [--listen=127.A.B.C] "
		                      "[--session=N] [--single-session] [--log-keys] "
		                      "[--reconnect-tokens]\n");
		return 2;
	}
	/* First: the SAM file's MD4 needs OpenSSL's legacy provider, which this loads. */
	if (!winpr_InitializeSSL(WINPR_SSL_INIT_DEFAULT))
	{
		say("can't initialise OpenSSL");
		return 2;
	}
	/* The SAM file beside the certificate: the run's own folder. */
	(void)snprintf(rt.sam, sizeof(rt.sam), "%s.sam", rt.cert);
	if (account && strchr(account, ':'))
		(void)snprintf(rt.password, sizeof(rt.password), "%s", strchr(account, ':') + 1);
	if (account && !write_sam(account))
	{
		say("can't write the SAM file %s (MD4 unavailable?)", rt.sam);
		return 2;
	}
	InitializeCriticalSection(&rt.lock);
	rt.command = CreateEvent(NULL, TRUE, FALSE, NULL);
	if (!rt.command || !WTSRegisterWtsApiFunctionTable(FreeRDP_InitWtsApi()))
		return 2;
	WSADATA wsa;
	if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0)
		return 2;
	freerdp_listener* l = freerdp_listener_new();
	if (!l)
		return 2;
	l->PeerAccepted = peer_accepted;
	if (control && !CreateThread(NULL, 0, control_main, (void*)control, 0, NULL))
		return 2;
	/* This machine only (the Sample listens on every address). */
	if (!l->Open(l, address, (UINT16)port))
	{
		say("can't listen on %s:%ld", address, port);
		return 2;
	}
	say("listening on %s:%ld (nla=%s restricted-admin=%s remote-guard=%s)", address, port,
	    on_off(rt.nla), on_off(rt.restricted_admin), on_off(rt.remote_guard));
	for (;;)
	{
		HANDLE h[32];
		DWORD n = l->GetEventHandles(l, h, 32);
		if (n == 0 || WaitForMultipleObjects(n, h, FALSE, INFINITE) == WAIT_FAILED ||
		    !l->CheckFileDescriptor(l))
			break;
	}
	l->Close(l);
	freerdp_listener_free(l);
	return 0;
}
