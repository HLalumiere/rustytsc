/**
 * rt-server: rustytsc's own test server (docs/SMOKE-PLAN.md), stage 1.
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
 * plain line per event on stdout ("rt-server: ..."), and a FIFO of commands.
 *
 *   rt-server --port=N --cert=FILE --key=FILE [--nla --account=USER:PASSWORD]
 *             [--restricted-admin] [--remote-guard] [--control=FIFO]
 *
 * It listens on 127.0.0.1 only. With --nla, NLA is the only security offered (no TLS to
 * fall back to), and the account is the only one that signs in. The FIFO takes one
 * command a line:
 *   set nla|restricted-admin|remote-guard on|off   for connections accepted afterwards;
 *                                                  answered "control: NAME is on|off"
 *   logoff | disconnect | errinfo HEX | drop       for the next (or current) signed-in
 *                                                  connection; answered "control: queued
 *                                                  ...", then that connection's line
 *   cancel                                         drops a queued command no connection
 *                                                  took; answered "control: cancelled
 *                                                  "COMMAND"" or "control: nothing queued"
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
#include <freerdp/codec/rfx.h>
#include <freerdp/codec/nsc.h>
#include <freerdp/codec/color.h>
#include <freerdp/channels/wtsvc.h>
#include <freerdp/channels/channels.h>
#include <freerdp/crypto/certificate.h>
#include <freerdp/crypto/privatekey.h>

/* How long a connection waits for the client to hang up after its Close. */
#define CLOSE_WAIT_MS 10000

typedef struct
{
	rdpContext _p;
	RFX_CONTEXT* rfx;
	NSC_CONTEXT* nsc;
	wStream* s;
	HANDLE vcm;
	BOOL activated;
	BOOL logged_on;
	BOOL closing;          /* Close sent: wait for the client to hang up */
	UINT64 close_deadline; /* GetTickCount64() past which it stops waiting */
	unsigned id;
	UINT32 frame_id;
} rtPeerContext;

static struct
{
	const char* cert;
	const char* key;
	char sam[MAX_PATH];
	BOOL nla, restricted_admin, remote_guard;
	CRITICAL_SECTION lock; /* guards the flags above (set) and the pending command */
	char pending[128];
	HANDLE command; /* manual reset: a command waits in `pending` */
	unsigned connections;
} rt;

/* One line per event, whole, at once (the smoke scripts read it as it grows). */
WINPR_ATTR_FORMAT_ARG(1, 2)
static void say(WINPR_FORMAT_ARG const char* fmt, ...)
{
	char line[512];
	va_list ap;
	va_start(ap, fmt);
	(void)vsnprintf(line, sizeof(line), fmt, ap);
	va_end(ap);
	(void)fprintf(stdout, "rt-server: %s\n", line);
	(void)fflush(stdout);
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
	Stream_Free(c->s, TRUE);
	rfx_context_free(c->rfx);
	nsc_context_free(c->nsc);
	if (c->vcm && c->vcm != INVALID_HANDLE_VALUE)
		WTSCloseServer(c->vcm);
}

static BOOL rt_context_new(freerdp_peer* client, rdpContext* ctx)
{
	rtPeerContext* c = (rtPeerContext*)ctx;
	if (!(c->rfx = rfx_context_new_ex(TRUE, freerdp_settings_get_uint32(ctx->settings,
	                                                                     FreeRDP_ThreadingFlags))))
		return FALSE;
	if (!rfx_context_reset(c->rfx, 1024, 768))
		return FALSE;
	if (!(c->nsc = nsc_context_new()) || !(c->s = Stream_New(NULL, 65536)))
		return FALSE;
	c->vcm = WTSOpenServerA((LPSTR)client->context);
	return c->vcm && c->vcm != INVALID_HANDLE_VALUE;
}

/* The Sample's background: 0xA0 grey, RemoteFX surface bits or NSCodec. */
static BOOL draw_background(freerdp_peer* client)
{
	rtPeerContext* c = (rtPeerContext*)client->context;
	rdpSettings* settings = client->context->settings;
	rdpUpdate* update = client->context->update;
	const UINT32 w = freerdp_settings_get_uint32(settings, FreeRDP_DesktopWidth);
	const UINT32 h = freerdp_settings_get_uint32(settings, FreeRDP_DesktopHeight);
	const UINT32 fmt = PIXEL_FORMAT_RGB24;
	const size_t bpp = FreeRDPGetBytesPerPixel(fmt);
	SURFACE_BITS_COMMAND cmd = { 0 };
	SURFACE_FRAME_MARKER fm = { 0 };
	BOOL ok = FALSE;
	BYTE* rgb = malloc(bpp * w * h);
	if (!rgb)
		return FALSE;
	memset(rgb, 0xA0, bpp * w * h);
	Stream_ResetPosition(c->s);
	if (freerdp_settings_get_bool(settings, FreeRDP_RemoteFxCodec) &&
	    (freerdp_settings_get_uint32(settings, FreeRDP_SurfaceCommandsSupported) &
	     SURFCMDS_STREAM_SURFACE_BITS))
	{
		RFX_RECT r = { 0, 0, (UINT16)w, (UINT16)h };
		rfx_context_set_pixel_format(c->rfx, fmt);
		if (!rfx_compose_message(c->rfx, c->s, &r, 1, rgb, w, h, (UINT32)(bpp * w)))
			goto out;
		cmd.bmp.codecID = (UINT16)freerdp_settings_get_uint32(settings, FreeRDP_RemoteFxCodecId);
		cmd.cmdType = CMDTYPE_STREAM_SURFACE_BITS;
	}
	else
	{
		if (!nsc_context_set_parameters(c->nsc, NSC_COLOR_FORMAT, fmt) ||
		    !nsc_compose_message(c->nsc, c->s, rgb, w, h, (UINT32)(bpp * w)))
			goto out;
		cmd.bmp.codecID = (UINT16)freerdp_settings_get_uint32(settings, FreeRDP_NSCodecId);
		cmd.cmdType = CMDTYPE_SET_SURFACE_BITS;
	}
	cmd.destRight = (UINT16)w;
	cmd.destBottom = (UINT16)h;
	cmd.bmp.bpp = 32;
	cmd.bmp.width = (UINT16)w;
	cmd.bmp.height = (UINT16)h;
	cmd.bmp.bitmapDataLength = (UINT32)Stream_GetPosition(c->s);
	cmd.bmp.bitmapData = Stream_Buffer(c->s);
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

/* After the Client Info PDU, which carries a password too unless the client leaves it
 * out (info.c: restricted admin and Remote Guard do). */
static BOOL rt_post_connect(freerdp_peer* client)
{
	rtPeerContext* c = (rtPeerContext*)client->context;
	rdpSettings* s = client->context->settings;
	if (!rfx_context_reset(c->rfx, freerdp_settings_get_uint32(s, FreeRDP_DesktopWidth),
	                       freerdp_settings_get_uint32(s, FreeRDP_DesktopHeight)))
		return FALSE;
	say("connection %u: post-connect console=%s session-id=%" PRIu32 " desktop=%" PRIu32
	    "x%" PRIu32 " monitors=%" PRIu32 " password=%s",
	    c->id, freerdp_settings_get_bool(s, FreeRDP_ConsoleSession) ? "yes" : "no",
	    freerdp_settings_get_uint32(s, FreeRDP_RedirectedSessionId),
	    freerdp_settings_get_uint32(s, FreeRDP_DesktopWidth),
	    freerdp_settings_get_uint32(s, FreeRDP_DesktopHeight),
	    freerdp_settings_get_uint32(s, FreeRDP_MonitorCount), password_state(s));
	return TRUE;
}

static BOOL rt_activate(freerdp_peer* client)
{
	rtPeerContext* c = (rtPeerContext*)client->context;
	c->activated = TRUE;
	say("connection %u: activated", c->id);
	return draw_background(client);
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
	say("connection %u: suppress-output allow=%u", ((rtPeerContext*)context)->id, (unsigned)allow);
	return TRUE;
}

/* A command from the FIFO, in the peer's own thread. FALSE: the peer's loop ends. */
static BOOL run_command(freerdp_peer* client, const char* cmd)
{
	rtPeerContext* c = (rtPeerContext*)client->context;
	unsigned long code = 0;
	if (strcmp(cmd, "drop") == 0)
	{
		say("connection %u: drop", c->id);
		return FALSE; /* the loop's end disconnects without a PDU */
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
	c->activated = FALSE;
	return closed;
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
	client->Logon = rt_logon;
	client->PostConnect = rt_post_connect;
	client->Activate = rt_activate;
	client->context->update->RefreshRect = rt_refresh_rect;
	client->context->update->SuppressOutput = rt_suppress_output;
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
		if (status == WAIT_TIMEOUT)
		{
			timed_out = TRUE;
			say("connection %u: the client didn't hang up within %d s of the close", c->id,
			    CLOSE_WAIT_MS / 1000);
			break;
		}
		if (!client->CheckFileDescriptor(client) ||
		    !WTSVirtualChannelManagerCheckFileDescriptor(c->vcm))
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
	}
	say("connection %u: ended (signed in: %s%s)", c->id, c->logged_on ? "yes" : "no",
	    hung_up ? ", the client hung up after the close"
	            : (c->closing && !timed_out ? ", not by the client's hang-up" : ""));
	client->Disconnect(client);
fail:
	freerdp_peer_context_free(client);
	freerdp_peer_free(client);
	return 0;
}

/* The FIFO: one command a line. Opened read-write, so it never reads end-of-file when a
 * writer closes. Each line is answered once it took effect (set) or was queued. */
static DWORD WINAPI control_main(LPVOID arg)
{
	FILE* f = fopen((const char*)arg, "r+");
	char line[128];
	if (!f)
	{
		say("control: can't open %s", (const char*)arg);
		return 0;
	}
	while (fgets(line, sizeof(line), f))
	{
		line[strcspn(line, "\r\n")] = '\0';
		char what[32] = { 0 }, value[8] = { 0 }, extra[2] = { 0 };
		unsigned long code = 0;
		if (strcmp(line, "quit") == 0)
		{
			say("control: quitting");
			_exit(0);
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
		if (strcmp(line, "logoff") != 0 && strcmp(line, "disconnect") != 0 &&
		    strcmp(line, "drop") != 0 && sscanf(line, "errinfo %lx %1s", &code, extra) != 1)
		{
			say("control: unknown command \"%s\"", line);
			continue;
		}
		EnterCriticalSection(&rt.lock);
		strncpy(rt.pending, line, sizeof(rt.pending) - 1);
		(void)SetEvent(rt.command);
		LeaveCriticalSection(&rt.lock);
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
		else
		{
			(void)fprintf(stderr, "rt-server: unknown argument %s\n", a);
			return 2;
		}
	}
	if (port < 1 || port > 65535 || !rt.cert || !rt.key || (rt.nla && !account))
	{
		(void)fprintf(stderr, "usage: rt-server --port=N --cert=FILE --key=FILE [--nla "
		                      "--account=USER:PASSWORD] [--restricted-admin] [--remote-guard] "
		                      "[--control=FIFO]\n");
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
	/* 127.0.0.1 only (the Sample listens on every address). */
	if (!l->Open(l, "127.0.0.1", (UINT16)port))
	{
		say("can't listen on 127.0.0.1:%ld", port);
		return 2;
	}
	say("listening on 127.0.0.1:%ld (nla=%s restricted-admin=%s remote-guard=%s)", port,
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
