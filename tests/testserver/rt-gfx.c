/**
 * rt-server's module for the graphics pipeline (MS-RDPEGFX, rt-server.h). Licensed as
 * rt-server.c (Apache-2.0).
 *
 * Only with --gfx: the server offers the pipeline (SupportGraphicsPipeline, which stays on
 * when the client's core data says it supports it), and logs at the client's sign-in:
 *   connection N: graphics: offered, the client supports it: yes|no; H.264: libx264
 *                 (or "H.264: none: rt-server built without libavcodec", or "... no
 *                 libx264 encoder in libavcodec")
 * Once drdynvc is ready it opens the channel (FreeRDP's rdpgfx_server_context, driven from
 * the connection's thread: no thread of its own), logs the client's capability sets, and
 * confirms the highest version it knows (10.7 down to 8.0):
 *   connection N: graphics: the client advertises 10.7 (flags 0x0), 10.6 (...), ...
 *   connection N: graphics: version 10.7 confirmed (0x000A0701, flags 0x00000000), AVC420 yes
 * Then the desktop: ResetGraphics at its size, surface 1 made and mapped at 0,0, and drawn
 * in one frame by two SolidFills: 0xA0 grey (as rt-server.c's surface bits) with a 1-pixel
 * green (0, 255, 0) frame at its edges (scripts/gfx-smoke.sh finds the desktop in a picture
 * by it). From then on rt_draw (a reactivation, a resize) comes here: the desktop is made
 * and drawn again, at its size then.
 *   connection N: graphics: desktop WxH on surface S (frame F)
 * Every frame is StartFrame ... EndFrame; each acknowledgement is logged (outside "gfx
 * play", which sums them up each second):
 *   connection N: graphics: frame F acknowledged, queue depth Q, T decoded, K in flight
 *
 * The server keeps the picture it means the surface to show (the reference), changed by
 * each command as the client should change its surface; "gfx dump" writes it out, to
 * compare with a picture of the window. Its commands (the FIFO's "gfx ..."), each in a
 * frame of its own, answered "connection N: gfx ..." once sent (or why not):
 *   gfx fill X Y W H RRGGBB       SolidFill
 *   gfx move X Y W H DX DY        SurfaceToSurface: the rectangle copied to DX,DY (it may
 *                                 overlap its source, as a scroll does)
 *   gfx cache X Y W H DX DY       SurfaceToCache (slot 1), then CacheToSurface at DX,DY
 *   gfx codec uncompressed|planar|avc420   how "gfx image", "gfx redraw" and "gfx play"
 *                                 send pixels (uncompressed at first). AVC420 needs the
 *                                 client's capabilities to allow it and libavcodec with
 *                                 libx264: then the whole surface is one H.264 picture
 *                                 (4:2:0, FreeRDP's RGB to YUV formula), its region
 *                                 rectangle the part that changed
 *   gfx image X Y W H [SEED]      a pattern of 32x32 squares of 8 colours (from SEED)
 *   gfx picture FILE              a PPM picture (P6, 255 levels, no larger than the
 *                                 surface) at the surface's corner, sent as "gfx image" is
 *                                 (scripts/compare-guided.sh: coloured text through AVC420)
 *   gfx qp N                      how hard H.264 squeezes from now on (x264's quantizer,
 *                                 0 to 51; 16 at first, 0 loses nothing): the next
 *                                 picture starts a new stream
 *   gfx redraw                    the whole reference again (after "gfx break")
 *   gfx play SECONDS [FPS]        frames for that long (30 a second unless FPS): a 64-pixel
 *                                 red bar moving 16 pixels a frame across a dark blue band
 *                                 (the desktop's 100 rows above its bottom 100). Paced as a
 *                                 server does: no new frame while 4 are unacknowledged.
 *                                 Each second, and at the end:
 *     connection N: graphics: play: S s: X frames sent, Y acknowledged, K in flight (at most
 *                   M), H held
 *     connection N: graphics: play: frame F acknowledged after D ms without one
 *     connection N: graphics: play: holding: K frames in flight
 *     connection N: graphics: play: going on after D ms held
 *     connection N: graphics: play: display updates off: not drawing
 *     connection N: graphics: play: drawing again after D ms off
 *                                 (the client's Suppress Output, honoured as Windows does:
 *                                 no frames while the display updates are off)
 *     connection N: graphics: play done: X frames in S s, Y acknowledged, at most M in
 *                   flight, H held
 *   gfx stop                      the play ends now
 *   gfx stats                     the counts so far (frames sent and acknowledged, in
 *                                 flight, the last queue depth)
 *   gfx dump FILE                 the reference as a PPM picture (P6)
 *   gfx break on|off              the controls: commands change the reference but send
 *                                 nothing (fill, move, cache) or the inverted colours
 *                                 (image, redraw, play): what the client shows is then
 *                                 wrong, and the checks must see it
 *   gfx bad                       a SolidFill of a surface there isn't: a message the
 *                                 client can't follow
 *   gfx acks count|ignore         acknowledgements counted, or not (a control: in flight
 *                                 grows as if the client never acknowledged)
 *   gfx suppress honour|ignore    the play stops while the client has display updates
 *                                 off (Suppress Output), or goes on as a server without it
 *                                 does: paced by the acknowledgements alone
 *   gfx caps honour|ignore        a client that advertises its capabilities again (it lost
 *                                 its pictures) gets a new pipeline: they are confirmed and
 *                                 the desktop made and drawn anew; or no answer, as from a
 *                                 server that doesn't take that
 */
#include <stdio.h>
#include <string.h>

#include <winpr/wtsapi.h>
#include <winpr/sysinfo.h>
#include <winpr/thread.h>
#include <freerdp/freerdp.h>
#include <freerdp/channels/wtsvc.h>
#include <freerdp/channels/rdpgfx.h>
#include <freerdp/server/rdpgfx.h>
#include <freerdp/codec/color.h>
#include <freerdp/codec/planar.h>

#ifdef RT_WITH_AVCODEC
#include <libavcodec/avcodec.h>
#include <libavutil/opt.h>
#include <libavutil/frame.h>
#endif

#include "rt-server.h"

#define SURFACE 1
#define CACHE_SLOT 1
#define MAX_IN_FLIGHT 4
#define BAR 64
#define BAR_STEP 16
#define SQUARE 32

/* Set by --gfx. */
static BOOL offered;

enum codec
{
	UNCOMPRESSED,
	PLANAR,
	AVC420
};
static const char* const codec_names[] = { "uncompressed", "planar", "avc420" };

typedef struct
{
	rtPeerContext* c;
	/* All of it the connection's thread's (the ticker reads `c` and `fps` only). */
	RdpgfxServerContext* gfx;
	BOOL tried, failed, caps, confirmed, avc;
	UINT32 version, flags;
	UINT32 w, h;  /* the surface's size; 0 before it is made */
	BYTE* ref;    /* the reference, BGRX, w x h */
	enum codec codec;
	BOOL broken, ignore_acks, ignore_suppress, off;
	BOOL restart, ignore_caps; /* the client advertised again: start anew, or don't answer */
	UINT64 off_ms;
	UINT32 frame; /* the next frame's id */
	UINT64 sent, acked, max_in_flight;
	UINT32 last_queue;
	UINT64 last_ack_ms;
	/* gfx play */
	BOOL playing, holding;
	UINT64 play_start, play_end, next_ms, sec_ms, hold_ms;
	UINT32 fps, bar;
	UINT64 p_sent, p_acked, p_held, p_max, s_sent, s_acked, s_held, s_max;
	HANDLE ticker, ticker_stop;
	BITMAP_PLANAR_CONTEXT* planar;
#ifdef RT_WITH_AVCODEC
	AVCodecContext* enc;
	AVFrame* pic;
	AVPacket* pkt;
	UINT32 enc_w, enc_h;
	UINT32 qp;    /* x264's quantizer, less 1; 0: the 16 it starts with */
	INT64 pts;
#endif
} rtGfx;

static rtGfx* of(rtPeerContext* c)
{
	return (rtGfx*)c->m[RT_GFX];
}

static UINT64 now_ms(void)
{
	return GetTickCount64();
}

static UINT64 in_flight(const rtGfx* g)
{
	return g->sent > g->acked ? g->sent - g->acked : 0;
}

static BOOL gfx_option(const char* arg)
{
	if (strcmp(arg, "--gfx") != 0)
		return FALSE;
	offered = TRUE;
	return TRUE;
}

static BOOL gfx_init(rtPeerContext* c)
{
	rtGfx* g = calloc(1, sizeof(*g));
	if (!g)
		return FALSE;
	g->c = c;
	c->m[RT_GFX] = g;
	return TRUE;
}

static BOOL gfx_settings(rtPeerContext* c, rdpSettings* s)
{
	WINPR_UNUSED(c);
	/* Read back after the client's core data: on only if it supports the pipeline too. */
	return !offered || freerdp_settings_set_bool(s, FreeRDP_SupportGraphicsPipeline, TRUE);
}

/* The H.264 encoder's name, or why there is none. */
static const char* h264_encoder(void)
{
#ifdef RT_WITH_AVCODEC
	const AVCodec* codec = avcodec_find_encoder_by_name("libx264");
	return codec ? codec->name : "none: no libx264 encoder in libavcodec";
#else
	return "none: rt-server built without libavcodec";
#endif
}

static BOOL gfx_post_connect(rtPeerContext* c)
{
	if (offered)
		rt_say("connection %u: graphics: offered, the client supports it: %s; H.264: %s", c->id,
		       freerdp_settings_get_bool(c->_p.settings, FreeRDP_SupportGraphicsPipeline) ? "yes"
		                                                                                    : "no",
		       h264_encoder());
	return TRUE;
}

/* "10.7", "8.1", ... */
static const char* version_name(UINT32 v)
{
	switch (v)
	{
		case RDPGFX_CAPVERSION_8:
			return "8.0";
		case RDPGFX_CAPVERSION_81:
			return "8.1";
		case RDPGFX_CAPVERSION_10:
			return "10.0";
		case RDPGFX_CAPVERSION_101:
			return "10.1";
		case RDPGFX_CAPVERSION_102:
			return "10.2";
		case RDPGFX_CAPVERSION_103:
			return "10.3";
		case RDPGFX_CAPVERSION_104:
			return "10.4";
		case RDPGFX_CAPVERSION_105:
			return "10.5";
		case RDPGFX_CAPVERSION_106:
			return "10.6";
		case RDPGFX_CAPVERSION_106_ERR:
			return "10.6 (0x000A0601)";
		case RDPGFX_CAPVERSION_107:
			return "10.7";
		case 0x000B0101u: /* 11.x: Azure's, undocumented */
			return "11.1";
		case 0x000B0200u:
			return "11.2";
		case 0x000B0300u:
			return "11.3";
		case 0x000B0500u:
			return "11.5";
		case 0x00005254u: /* the client's own, for HEVC */
			return "rustytsc's own";
		case 0x00010000u: /* FreeRDP's own */
			return "FreeRDP 1";
		default:
			return "unknown";
	}
}

/* The client's capability sets: logged, and the highest version known here confirmed
 * (in the channel's read, the connection's thread). */
static UINT on_caps(RdpgfxServerContext* ctx, const RDPGFX_CAPS_ADVERTISE_PDU* pdu)
{
	rtGfx* g = ctx->custom;
	static const UINT32 known[] = { RDPGFX_CAPVERSION_107, RDPGFX_CAPVERSION_106,
		                            RDPGFX_CAPVERSION_105, RDPGFX_CAPVERSION_104,
		                            RDPGFX_CAPVERSION_103, RDPGFX_CAPVERSION_102,
		                            RDPGFX_CAPVERSION_101, RDPGFX_CAPVERSION_10,
		                            RDPGFX_CAPVERSION_81,  RDPGFX_CAPVERSION_8 };
	char line[900] = { 0 };
	for (UINT16 i = 0; i < pdu->capsSetCount; i++)
	{
		const size_t used = strlen(line);
		(void)snprintf(line + used, sizeof(line) - used, "%s%s (flags 0x%" PRIx32 ")",
		               i ? ", " : "", version_name(pdu->capsSets[i].version),
		               pdu->capsSets[i].flags);
	}
	rt_say("connection %u: graphics: the client advertises %s", g->c->id,
	       pdu->capsSetCount ? line : "nothing");
	if (g->confirmed && g->ignore_caps)
	{
		rt_say("connection %u: graphics: advertised again: not answered", g->c->id);
		return CHANNEL_RC_OK;
	}
	const RDPGFX_CAPSET* pick = NULL;
	for (size_t k = 0; k < ARRAYSIZE(known) && !pick; k++)
		for (UINT16 i = 0; i < pdu->capsSetCount && !pick; i++)
			if (pdu->capsSets[i].version == known[k])
				pick = &pdu->capsSets[i];
	g->caps = TRUE;
	if (!pick)
	{
		rt_say("connection %u: graphics: no capability set known here: not confirmed", g->c->id);
		return CHANNEL_RC_OK;
	}
	RDPGFX_CAPSET set = *pick;
	RDPGFX_CAPS_CONFIRM_PDU confirm = { .capsSet = &set };
	const UINT rc = ctx->CapsConfirm(ctx, &confirm);
	if (rc != CHANNEL_RC_OK)
	{
		rt_say("connection %u: graphics: confirming %s failed (%" PRIu32 ")", g->c->id,
		       version_name(set.version), rc);
		return rc;
	}
	g->restart = g->confirmed;
	g->version = set.version;
	g->flags = set.flags;
	/* 8.1: AVC420 if the client says so; 10.0 on: unless it says it can't. */
	g->avc = (set.version == RDPGFX_CAPVERSION_81)
	             ? (set.flags & RDPGFX_CAPS_FLAG_AVC420_ENABLED) != 0
	             : (set.version >= RDPGFX_CAPVERSION_10 &&
	                !(set.flags & RDPGFX_CAPS_FLAG_AVC_DISABLED));
	g->confirmed = TRUE;
	rt_say("connection %u: graphics: version %s confirmed (0x%08" PRIX32 ", flags 0x%08" PRIX32
	       "), AVC420 %s",
	       g->c->id, version_name(set.version), set.version, set.flags, g->avc ? "yes" : "no");
	return CHANNEL_RC_OK;
}

/* Play's summary for the second just past (and the counts started again). */
static void play_second(rtGfx* g)
{
	rt_say("connection %u: graphics: play: %" PRIu64 " s: %" PRIu64 " frames sent, %" PRIu64
	       " acknowledged, %" PRIu64 " in flight (at most %" PRIu64 "), %" PRIu64 " held",
	       g->c->id, (now_ms() - g->play_start + 500) / 1000, g->s_sent, g->s_acked,
	       in_flight(g), g->s_max, g->s_held);
	g->s_sent = g->s_acked = g->s_held = 0;
	g->s_max = in_flight(g);
}

static UINT on_ack(RdpgfxServerContext* ctx, const RDPGFX_FRAME_ACKNOWLEDGE_PDU* pdu)
{
	rtGfx* g = ctx->custom;
	const UINT64 now = now_ms();
	g->last_queue = pdu->queueDepth;
	if (g->ignore_acks)
		return CHANNEL_RC_OK;
	if (g->acked < g->sent)
		g->acked++;
	if (g->playing)
	{
		g->p_acked++;
		g->s_acked++;
		if (g->last_ack_ms && now - g->last_ack_ms > 300)
			rt_say("connection %u: graphics: play: frame %" PRIu32
			       " acknowledged after %" PRIu64 " ms without one",
			       g->c->id, pdu->frameId, now - g->last_ack_ms);
	}
	else
		rt_say("connection %u: graphics: frame %" PRIu32 " acknowledged, queue depth %" PRIu32
		       ", %" PRIu32 " decoded, %" PRIu64 " in flight",
		       g->c->id, pdu->frameId, pdu->queueDepth, pdu->totalFramesDecoded, in_flight(g));
	g->last_ack_ms = now;
	return CHANNEL_RC_OK;
}

static UINT on_qoe(RdpgfxServerContext* ctx, const RDPGFX_QOE_FRAME_ACKNOWLEDGE_PDU* pdu)
{
	rtGfx* g = ctx->custom;
	if (!g->playing)
		rt_say("connection %u: graphics: QoE for frame %" PRIu32 ": %u ms to decode, %u to show",
		       g->c->id, pdu->frameId, (unsigned)pdu->timeDiffSE, (unsigned)pdu->timeDiffEDR);
	return CHANNEL_RC_OK;
}

/* --- The reference ---------------------------------------------------------------------- */

static void ref_fill(rtGfx* g, UINT32 x, UINT32 y, UINT32 w, UINT32 h, const BYTE bgrx[4])
{
	for (UINT32 j = y; j < y + h; j++)
		for (UINT32 i = x; i < x + w; i++)
			memcpy(g->ref + 4 * ((size_t)j * g->w + i), bgrx, 4);
}

/* The rectangle at X,Y copied to DX,DY (through a copy: they may overlap). */
static BOOL ref_copy(rtGfx* g, UINT32 x, UINT32 y, UINT32 w, UINT32 h, UINT32 dx, UINT32 dy)
{
	BYTE* tmp = malloc(4ull * w * h);
	if (!tmp)
		return FALSE;
	for (UINT32 j = 0; j < h; j++)
		memcpy(tmp + 4ull * j * w, g->ref + 4 * ((size_t)(y + j) * g->w + x), 4ull * w);
	for (UINT32 j = 0; j < h; j++)
		memcpy(g->ref + 4 * ((size_t)(dy + j) * g->w + dx), tmp + 4ull * j * w, 4ull * w);
	free(tmp);
	return TRUE;
}

/* The 8 colours of "gfx image" (BGRX). */
static const BYTE palette[8][4] = { { 0x20, 0x20, 0xE0, 0xFF }, { 0x20, 0xC0, 0x20, 0xFF },
	                                { 0xE0, 0x40, 0x20, 0xFF }, { 0x20, 0xE0, 0xE0, 0xFF },
	                                { 0xE0, 0x20, 0xE0, 0xFF }, { 0xE0, 0xE0, 0x20, 0xFF },
	                                { 0xF0, 0xF0, 0xF0, 0xFF }, { 0x30, 0x30, 0x30, 0xFF } };

static void ref_image(rtGfx* g, UINT32 x, UINT32 y, UINT32 w, UINT32 h, UINT32 seed)
{
	for (UINT32 j = 0; j < h; j++)
		for (UINT32 i = 0; i < w; i++)
			memcpy(g->ref + 4 * ((size_t)(y + j) * g->w + x + i),
			       palette[(i / SQUARE + 3 * (j / SQUARE) + seed) % 8], 4);
}

/* The play's band: the desktop's 100 rows above its bottom 100 (a third of a small one). */
static void band_rect(const rtGfx* g, UINT32* y, UINT32* h)
{
	*h = g->h >= 300 ? 100 : g->h / 3;
	*y = g->h >= 300 ? g->h - 200 : g->h / 3;
}

/* The band, with the bar at its place now. */
static void ref_band(rtGfx* g)
{
	static const BYTE blue[4] = { 0x60, 0x20, 0x10, 0xFF }, red[4] = { 0x20, 0x20, 0xE0, 0xFF };
	UINT32 y = 0, h = 0;
	band_rect(g, &y, &h);
	ref_fill(g, 0, y, g->w, h, blue);
	const UINT32 x = g->bar % (g->w > BAR ? g->w - BAR : 1);
	if (h > 20)
		ref_fill(g, x, y + 10, BAR < g->w ? BAR : g->w, h - 20, red);
}

/* --- Sending ---------------------------------------------------------------------------- */

static BOOL start_frame(rtGfx* g)
{
	RDPGFX_START_FRAME_PDU start = { .timestamp = 0, .frameId = g->frame };
	return g->gfx->StartFrame(g->gfx, &start) == CHANNEL_RC_OK;
}

static BOOL end_frame(rtGfx* g)
{
	RDPGFX_END_FRAME_PDU end = { .frameId = g->frame };
	const BOOL ok = g->gfx->EndFrame(g->gfx, &end) == CHANNEL_RC_OK;
	g->frame++;
	if (ok)
	{
		g->sent++;
		if (in_flight(g) > g->max_in_flight)
			g->max_in_flight = in_flight(g);
	}
	return ok;
}

static BOOL send_fill(rtGfx* g, const RECTANGLE_16* rects, UINT16 n, const BYTE bgrx[4])
{
	RDPGFX_SOLID_FILL_PDU fill = { .surfaceId = SURFACE,
		                           .fillPixel = { .B = bgrx[0], .G = bgrx[1], .R = bgrx[2], .XA = 0xFF },
		                           .fillRectCount = n,
		                           .fillRects = (RECTANGLE_16*)rects };
	return g->gfx->SolidFill(g->gfx, &fill) == CHANNEL_RC_OK;
}

#ifdef RT_WITH_AVCODEC
static void enc_free(rtGfx* g)
{
	avcodec_free_context(&g->enc);
	av_frame_free(&g->pic);
	av_packet_free(&g->pkt);
	g->enc_w = g->enc_h = 0;
}

/* An encoder for the surface's size. A new surface takes a new stream, starting with a key
 * frame: desktop() frees the encoder with the old one. */
static BOOL enc_ready(rtGfx* g)
{
	if (g->enc && g->enc_w == g->w && g->enc_h == g->h)
		return TRUE;
	enc_free(g);
	const AVCodec* codec = avcodec_find_encoder_by_name("libx264");
	if (!codec || !(g->enc = avcodec_alloc_context3(codec)) || !(g->pic = av_frame_alloc()) ||
	    !(g->pkt = av_packet_alloc()))
	{
		enc_free(g);
		return FALSE;
	}
	g->enc->width = (int)g->w;
	g->enc->height = (int)g->h;
	g->enc->pix_fmt = AV_PIX_FMT_YUV420P;
	g->enc->color_range = AVCOL_RANGE_JPEG;
	g->enc->time_base = (AVRational){ 1, 30 };
	g->enc->framerate = (AVRational){ 30, 1 };
	g->enc->gop_size = 100000;
	g->enc->max_b_frames = 0;
	g->enc->thread_count = 1;
	(void)av_opt_set(g->enc->priv_data, "preset", "ultrafast", 0);
	(void)av_opt_set(g->enc->priv_data, "tune", "zerolatency", 0);
	char qp[8];
	(void)snprintf(qp, sizeof(qp), "%u", (unsigned)(g->qp ? g->qp - 1 : 16));
	(void)av_opt_set(g->enc->priv_data, "qp", qp, 0);
	if (avcodec_open2(g->enc, codec, NULL) < 0)
	{
		enc_free(g);
		return FALSE;
	}
	g->pic->format = AV_PIX_FMT_YUV420P;
	g->pic->width = (int)g->w;
	g->pic->height = (int)g->h;
	if (av_frame_get_buffer(g->pic, 0) < 0)
	{
		enc_free(g);
		return FALSE;
	}
	g->enc_w = g->w;
	g->enc_h = g->h;
	g->pts = 0;
	return TRUE;
}

/* The whole reference as one H.264 picture (inverted when broken), its region the
 * rectangle given: FreeRDP's RGB to YUV formula (prim_internal.h), so that its YUV to RGB
 * gives the colours back. */
static BOOL send_avc420(rtGfx* g, const RECTANGLE_16* r)
{
	if (!enc_ready(g) || av_frame_make_writable(g->pic) < 0)
		return FALSE;
	const BYTE inv = g->broken ? 0xFF : 0;
	for (UINT32 y = 0; y < g->h; y++)
	{
		const BYTE* row = g->ref + 4ull * y * g->w;
		BYTE* Y = g->pic->data[0] + (size_t)y * (size_t)g->pic->linesize[0];
		for (UINT32 x = 0; x < g->w; x++)
		{
			const INT32 B = row[4 * x] ^ inv, G = row[4 * x + 1] ^ inv, R = row[4 * x + 2] ^ inv;
			Y[x] = (BYTE)((54 * R + 183 * G + 18 * B) >> 8);
		}
	}
	for (UINT32 y = 0; y < (g->h + 1) / 2; y++)
	{
		BYTE* U = g->pic->data[1] + (size_t)y * (size_t)g->pic->linesize[1];
		BYTE* V = g->pic->data[2] + (size_t)y * (size_t)g->pic->linesize[2];
		for (UINT32 x = 0; x < (g->w + 1) / 2; x++)
		{
			INT32 R = 0, G = 0, B = 0, n = 0;
			for (UINT32 j = 2 * y; j < 2 * y + 2 && j < g->h; j++)
				for (UINT32 i = 2 * x; i < 2 * x + 2 && i < g->w; i++)
				{
					const BYTE* p = g->ref + 4 * ((size_t)j * g->w + i);
					B += p[0] ^ inv;
					G += p[1] ^ inv;
					R += p[2] ^ inv;
					n++;
				}
			R /= n;
			G /= n;
			B /= n;
			U[x] = (BYTE)(((-29 * R - 99 * G + 128 * B) >> 8) + 128);
			V[x] = (BYTE)(((128 * R - 116 * G - 12 * B) >> 8) + 128);
		}
	}
	g->pic->pts = g->pts++;
	if (avcodec_send_frame(g->enc, g->pic) < 0 || avcodec_receive_packet(g->enc, g->pkt) < 0)
		return FALSE;
	RECTANGLE_16 region = *r;
	RDPGFX_H264_QUANT_QUALITY q = { .qp = 16, .r = 0, .p = 0, .qualityVal = 100 };
	RDPGFX_AVC420_BITMAP_STREAM avc = {
		.meta = { .numRegionRects = 1, .regionRects = &region, .quantQualityVals = &q },
		.length = (UINT32)g->pkt->size,
		.data = g->pkt->data
	};
	RDPGFX_SURFACE_COMMAND cmd = { .surfaceId = SURFACE,
		                           .codecId = RDPGFX_CODECID_AVC420,
		                           .format = PIXEL_FORMAT_BGRX32,
		                           .left = r->left,
		                           .top = r->top,
		                           .right = r->right,
		                           .bottom = r->bottom,
		                           .width = (UINT32)(r->right - r->left),
		                           .height = (UINT32)(r->bottom - r->top),
		                           .extra = &avc };
	const BOOL ok = g->gfx->SurfaceCommand(g->gfx, &cmd) == CHANNEL_RC_OK;
	av_packet_unref(g->pkt);
	return ok;
}
#endif

/* The picture in FILE (P6, 255 levels) into the reference's corner; its size in *PW and
 * *PH. FALSE when it can't be read or is larger than the surface. */
static BOOL ref_picture(rtGfx* g, const char* file, unsigned* pw, unsigned* ph)
{
	FILE* f = fopen(file, "rb");
	unsigned max = 0;
	BOOL ok = f && fscanf(f, "P6 %u %u %u", pw, ph, &max) == 3 && max == 255 && fgetc(f) != EOF &&
	          *pw > 0 && *ph > 0 && *pw <= g->w && *ph <= g->h;
	BYTE* row = ok ? malloc(3ull * *pw) : NULL;
	for (unsigned y = 0; ok && row && y < *ph; y++)
	{
		ok = fread(row, 3, *pw, f) == *pw;
		BYTE* to = g->ref + 4 * ((size_t)y * g->w);
		for (unsigned x = 0; ok && x < *pw; x++)
		{
			to[4 * x] = row[3 * x + 2];
			to[4 * x + 1] = row[3 * x + 1];
			to[4 * x + 2] = row[3 * x];
		}
	}
	ok = ok && row;
	free(row);
	if (f)
		(void)fclose(f);
	return ok;
}

/* The reference's rectangle R sent with the codec now (inverted when broken). */
static BOOL send_pixels(rtGfx* g, const RECTANGLE_16* r)
{
	const UINT32 w = (UINT32)(r->right - r->left), h = (UINT32)(r->bottom - r->top);
	if (g->codec == AVC420)
	{
#ifdef RT_WITH_AVCODEC
		return send_avc420(g, r);
#else
		return FALSE;
#endif
	}
	BYTE* px = malloc(4ull * w * h);
	if (!px)
		return FALSE;
	for (UINT32 j = 0; j < h; j++)
	{
		memcpy(px + 4ull * j * w, g->ref + 4 * ((size_t)(r->top + j) * g->w + r->left), 4ull * w);
		if (g->broken)
			for (size_t i = 0; i < 4ull * w; i++)
				if (i % 4 != 3)
					px[4ull * j * w + i] ^= 0xFF;
	}
	RDPGFX_SURFACE_COMMAND cmd = { .surfaceId = SURFACE,
		                           .codecId = RDPGFX_CODECID_UNCOMPRESSED,
		                           .format = PIXEL_FORMAT_BGRX32,
		                           .left = r->left,
		                           .top = r->top,
		                           .right = r->right,
		                           .bottom = r->bottom,
		                           .width = w,
		                           .height = h,
		                           .length = 4 * w * h,
		                           .data = px };
	BYTE* planar = NULL;
	if (g->codec == PLANAR)
	{
		UINT32 size = 0;
		if ((!g->planar &&
		     !(g->planar = freerdp_bitmap_planar_context_new(PLANAR_FORMAT_HEADER_RLE, w, h))) ||
		    !freerdp_bitmap_planar_context_reset(g->planar, w, h))
		{
			free(px);
			return FALSE;
		}
		freerdp_planar_topdown_image(g->planar, TRUE);
		planar = freerdp_bitmap_compress_planar(g->planar, px, PIXEL_FORMAT_BGRX32, w, h, 4 * w,
		                                        NULL, &size);
		if (!planar)
		{
			free(px);
			return FALSE;
		}
		cmd.codecId = RDPGFX_CODECID_PLANAR;
		cmd.data = planar;
		cmd.length = size;
	}
	const BOOL ok = g->gfx->SurfaceCommand(g->gfx, &cmd) == CHANNEL_RC_OK;
	free(planar);
	free(px);
	return ok;
}

/* The desktop made again at its size now: ResetGraphics, surface 1 made and mapped, the
 * reference as rt-server.c's desktop (grey) with the green frame, sent as two SolidFills. */
static BOOL desktop(rtGfx* g)
{
	rdpSettings* s = g->c->_p.settings;
	const UINT32 w = freerdp_settings_get_uint32(s, FreeRDP_DesktopWidth);
	const UINT32 h = freerdp_settings_get_uint32(s, FreeRDP_DesktopHeight);
	BYTE* ref = (w >= 2 && h >= 2) ? calloc(4ull * w, h) : NULL;
	if (!ref)
		return FALSE;
	free(g->ref);
	g->ref = ref;
	MONITOR_DEF mon = { .left = 0, .top = 0, .right = (INT32)w - 1, .bottom = (INT32)h - 1,
		                .flags = MONITOR_PRIMARY };
	RDPGFX_RESET_GRAPHICS_PDU reset = { .width = w, .height = h, .monitorCount = 1,
		                                .monitorDefArray = &mon };
	RDPGFX_CREATE_SURFACE_PDU create = { .surfaceId = SURFACE, .width = (UINT16)w,
		                                 .height = (UINT16)h,
		                                 .pixelFormat = GFX_PIXEL_FORMAT_XRGB_8888 };
	RDPGFX_MAP_SURFACE_TO_OUTPUT_PDU map = { .surfaceId = SURFACE };
	g->w = w;
	g->h = h;
	/* A reset deletes every surface and cache entry at the client. */
	if (g->gfx->ResetGraphics(g->gfx, &reset) != CHANNEL_RC_OK ||
	    g->gfx->CreateSurface(g->gfx, &create) != CHANNEL_RC_OK ||
	    g->gfx->MapSurfaceToOutput(g->gfx, &map) != CHANNEL_RC_OK)
	{
		rt_say("connection %u: graphics: making the %" PRIu32 "x%" PRIu32 " desktop failed",
		       g->c->id, w, h);
		return FALSE;
	}
#ifdef RT_WITH_AVCODEC
	/* The client's decoder went with its surface, also when the size is the same. */
	enc_free(g);
#endif
	static const BYTE grey[4] = { 0xA0, 0xA0, 0xA0, 0xFF }, green[4] = { 0x00, 0xFF, 0x00, 0xFF };
	ref_fill(g, 0, 0, w, h, grey);
	ref_fill(g, 0, 0, w, 1, green);
	ref_fill(g, 0, h - 1, w, 1, green);
	ref_fill(g, 0, 0, 1, h, green);
	ref_fill(g, w - 1, 0, 1, h, green);
	const RECTANGLE_16 all = { 0, 0, (UINT16)w, (UINT16)h };
	const RECTANGLE_16 edges[4] = { { 0, 0, (UINT16)w, 1 },
		                            { 0, (UINT16)(h - 1), (UINT16)w, (UINT16)h },
		                            { 0, 0, 1, (UINT16)h },
		                            { (UINT16)(w - 1), 0, (UINT16)w, (UINT16)h } };
	const UINT32 frame = g->frame;
	const BOOL ok = start_frame(g) && send_fill(g, &all, 1, grey) && send_fill(g, edges, 4, green) &&
	                end_frame(g);
	rt_say("connection %u: graphics: desktop %" PRIu32 "x%" PRIu32 " on surface %u (frame %" PRIu32
	       ")%s",
	       g->c->id, w, h, SURFACE, frame, ok ? "" : ": sending failed");
	/* The reset took the RemoteApp windows' surfaces too (rt-rail.c). */
	return ok && rt_rail_draw_anew(g->c);
}

BOOL rt_gfx_active(rtPeerContext* c)
{
	const rtGfx* g = of(c);
	return g && g->confirmed && !g->failed;
}

BOOL rt_gfx_draw(rtPeerContext* c)
{
	rtGfx* g = of(c);
	return g && desktop(g);
}

/* A SolidFill of `surface` (send_fill's is the desktop's, and kept in the reference). */
static BOOL fill_surface(rtGfx* g, UINT16 surface, RECTANGLE_16 r, const BYTE bgr[3])
{
	RDPGFX_SOLID_FILL_PDU fill = { .surfaceId = surface,
		                           .fillPixel = { bgr[0], bgr[1], bgr[2], 0xFF },
		                           .fillRectCount = 1,
		                           .fillRects = &r };
	return g->gfx->SolidFill(g->gfx, &fill) == CHANNEL_RC_OK;
}

BOOL rt_gfx_window(rtPeerContext* c, UINT16 surface, UINT32 window, UINT32 w, UINT32 h,
                   const BYTE rgb[3], UINT32 border)
{
	rtGfx* g = of(c);
	if (!rt_gfx_active(c) || surface <= SURFACE)
		return FALSE;
	const BYTE inside[3] = { rgb[2], rgb[1], rgb[0] };
	const BYTE edge[3] = { rgb[2] / 2, rgb[1] / 2, rgb[0] / 2 };
	RDPGFX_CREATE_SURFACE_PDU create = { .surfaceId = surface, .width = (UINT16)w,
		                                 .height = (UINT16)h,
		                                 .pixelFormat = GFX_PIXEL_FORMAT_XRGB_8888 };
	RDPGFX_MAP_SURFACE_TO_WINDOW_PDU map = { .surfaceId = surface, .windowId = window,
		                                     .mappedWidth = w, .mappedHeight = h };
	const RECTANGLE_16 all = { 0, 0, (UINT16)w, (UINT16)h };
	const RECTANGLE_16 in = { (UINT16)border, (UINT16)border, (UINT16)(w - border),
		                      (UINT16)(h - border) };
	return g->gfx->CreateSurface(g->gfx, &create) == CHANNEL_RC_OK &&
	       g->gfx->MapSurfaceToWindow(g->gfx, &map) == CHANNEL_RC_OK && start_frame(g) &&
	       fill_surface(g, surface, all, edge) &&
	       (w <= 2 * border || h <= 2 * border || fill_surface(g, surface, in, inside)) &&
	       end_frame(g);
}

BOOL rt_gfx_window_letters(rtPeerContext* c, UINT16 surface)
{
	/* X, width, colour (BGR): paper, a stroke of three columns, and a red line. */
	static const struct
	{
		UINT16 x, w;
		BYTE bgr[3];
	} part[] = { { 100, 100, { 255, 255, 255 } }, { 120, 1, { 0, 128, 255 } },
		         { 121, 1, { 0, 0, 0 } }, { 122, 1, { 255, 128, 0 } }, { 160, 1, { 0, 0, 224 } } };
	rtGfx* g = of(c);
	BOOL ok = rt_gfx_active(c) && start_frame(g);
	for (size_t i = 0; i < sizeof(part) / sizeof(part[0]) && ok; i++)
	{
		const RECTANGLE_16 r = { part[i].x, 100, (UINT16)(part[i].x + part[i].w), 200 };
		ok = fill_surface(g, surface, r, part[i].bgr);
	}
	return ok && end_frame(g);
}

BOOL rt_gfx_window_gone(rtPeerContext* c, UINT16 surface)
{
	rtGfx* g = of(c);
	const RDPGFX_DELETE_SURFACE_PDU gone = { .surfaceId = surface };
	return !rt_gfx_active(c) || g->gfx->DeleteSurface(g->gfx, &gone) == CHANNEL_RC_OK;
}

/* --- gfx play ---------------------------------------------------------------------------- */

/* The ticker: wakes the connection FPS times a second while the play lasts. */
static DWORD WINAPI ticker_main(LPVOID arg)
{
	rtGfx* g = arg;
	const DWORD period = 1000 / (g->fps ? g->fps : 30);
	while (WaitForSingleObject(g->ticker_stop, period) == WAIT_TIMEOUT)
		rt_wake(g->c);
	return 0;
}

static void play_stop(rtGfx* g, const char* why)
{
	if (g->ticker)
	{
		(void)SetEvent(g->ticker_stop);
		(void)WaitForSingleObject(g->ticker, INFINITE);
		(void)CloseHandle(g->ticker);
		g->ticker = NULL;
	}
	if (g->ticker_stop)
	{
		(void)CloseHandle(g->ticker_stop);
		g->ticker_stop = NULL;
	}
	if (!g->playing)
		return;
	g->playing = FALSE;
	rt_say("connection %u: graphics: play done%s: %" PRIu64 " frames in %.1f s, %" PRIu64
	       " acknowledged, at most %" PRIu64 " in flight, %" PRIu64 " held",
	       g->c->id, why, g->p_sent, (double)(now_ms() - g->play_start) / 1000.0, g->p_acked,
	       g->p_max, g->p_held);
}

/* A turn of the loop while playing: the frame due, unless too many are in flight. */
static void play_tick(rtGfx* g)
{
	const UINT64 now = now_ms();
	if (now >= g->play_end)
	{
		if (now - g->sec_ms >= 500)
			play_second(g);
		play_stop(g, "");
		return;
	}
	if (now - g->sec_ms >= 1000)
	{
		play_second(g);
		g->sec_ms += 1000;
	}
	if (now < g->next_ms)
		return;
	if (g->c->output_off && !g->ignore_suppress)
	{
		if (!g->off)
		{
			g->off = TRUE;
			g->off_ms = now;
			rt_say("connection %u: graphics: play: display updates off: not drawing", g->c->id);
		}
		g->next_ms = now + 1000 / g->fps;
		return;
	}
	if (g->off)
	{
		g->off = FALSE;
		rt_say("connection %u: graphics: play: drawing again after %" PRIu64 " ms off", g->c->id,
		       now - g->off_ms);
	}
	g->next_ms += 1000 / g->fps;
	if (g->next_ms < now)
		g->next_ms = now + 1000 / g->fps;
	if (in_flight(g) >= MAX_IN_FLIGHT)
	{
		g->p_held++;
		g->s_held++;
		if (!g->holding)
		{
			g->holding = TRUE;
			g->hold_ms = now;
			rt_say("connection %u: graphics: play: holding: %" PRIu64 " frames in flight", g->c->id,
			       in_flight(g));
		}
		return;
	}
	if (g->holding)
	{
		g->holding = FALSE;
		rt_say("connection %u: graphics: play: going on after %" PRIu64 " ms held", g->c->id,
		       now - g->hold_ms);
	}
	g->bar += BAR_STEP;
	ref_band(g);
	UINT32 y = 0, h = 0;
	band_rect(g, &y, &h);
	const RECTANGLE_16 r = { 0, (UINT16)y, (UINT16)g->w, (UINT16)(y + h) };
	if (!start_frame(g) || !send_pixels(g, &r) || !end_frame(g))
	{
		rt_say("connection %u: graphics: play: sending a frame failed", g->c->id);
		play_stop(g, " (a frame failed)");
		return;
	}
	g->p_sent++;
	g->s_sent++;
	if (in_flight(g) > g->p_max)
		g->p_max = in_flight(g);
	if (in_flight(g) > g->s_max)
		g->s_max = in_flight(g);
}

/* --- The channel ------------------------------------------------------------------------ */

static BOOL open_channel(rtGfx* g)
{
	rtPeerContext* c = g->c;
	g->tried = TRUE;
	if (!(g->gfx = rdpgfx_server_context_new(c->vcm)))
		return FALSE;
	g->gfx->custom = g;
	g->gfx->rdpcontext = &c->_p;
	g->gfx->CapsAdvertise = on_caps;
	g->gfx->FrameAcknowledge = on_ack;
	g->gfx->QoeFrameAcknowledge = on_qoe;
	/* Read here, in the connection's thread (rt-server.h): no thread of the channel's. */
	if (!g->gfx->Initialize(g->gfx, TRUE) || !g->gfx->Open(g->gfx))
	{
		rt_say("connection %u: graphics: opening the channel failed", c->id);
		g->failed = TRUE;
		return TRUE;
	}
	rt_say("connection %u: graphics: opening the channel", c->id);
	return TRUE;
}

/* What the client sent on the channel. Before its capabilities came, one read a turn (a
 * read before the client opened the channel does nothing, and says so no differently than
 * one that found nothing); after, until there is nothing more. */
static void read_channel(rtGfx* g)
{
	for (int i = 0; i < 1000; i++)
	{
		const BOOL had_caps = g->caps;
		const UINT rc = rdpgfx_server_handle_messages(g->gfx);
		if (rc == ERROR_NO_DATA)
			break;
		if (rc != CHANNEL_RC_OK)
		{
			rt_say("connection %u: graphics: the channel failed (%" PRIu32
			       "): the client didn't open it, or closed it",
			       g->c->id, rc);
			g->failed = TRUE;
			play_stop(g, " (the channel failed)");
			break;
		}
		if (!had_caps && !g->caps)
			break;
	}
}

static BOOL gfx_poll(rtPeerContext* c)
{
	rtGfx* g = of(c);
	if (!offered || !g || g->failed)
		return TRUE;
	if (!g->tried)
	{
		if (!freerdp_settings_get_bool(c->_p.settings, FreeRDP_SupportGraphicsPipeline) ||
		    WTSVirtualChannelManagerGetDrdynvcState(c->vcm) != DRDYNVC_STATE_READY)
			return TRUE;
		if (!open_channel(g))
			return FALSE;
	}
	if (!g->gfx || g->failed)
		return TRUE;
	const BOOL was = g->confirmed;
	read_channel(g);
	/* Just confirmed: the desktop on the pipeline from now on. */
	if (!was && g->confirmed && !g->failed && !desktop(g))
		g->failed = TRUE;
	/* Advertised again (a client that lost its pictures, as mstsc does): the pipeline
	 * starts anew, no frame of the old one in flight. */
	if (g->restart && !g->failed)
	{
		g->restart = FALSE;
		g->acked = g->sent;
		rt_say("connection %u: graphics: advertised again: starting anew", c->id);
		if (!desktop(g))
			g->failed = TRUE;
	}
	if (g->playing)
		play_tick(g);
	return TRUE;
}

/* --- Commands ---------------------------------------------------------------------------- */

static BOOL inside(const rtGfx* g, UINT32 x, UINT32 y, UINT32 w, UINT32 h)
{
	return w > 0 && h > 0 && x < g->w && y < g->h && w <= g->w - x && h <= g->h - y;
}

static BOOL dump(const rtGfx* g, const char* path)
{
	FILE* f = fopen(path, "wb");
	if (!f)
		return FALSE;
	BYTE* row = malloc(3ull * g->w);
	BOOL ok = row && fprintf(f, "P6\n%" PRIu32 " %" PRIu32 "\n255\n", g->w, g->h) > 0;
	for (UINT32 y = 0; ok && y < g->h; y++)
	{
		for (UINT32 x = 0; x < g->w; x++)
		{
			const BYTE* p = g->ref + 4 * ((size_t)y * g->w + x);
			row[3 * x] = p[2];
			row[3 * x + 1] = p[1];
			row[3 * x + 2] = p[0];
		}
		ok = fwrite(row, 3, g->w, f) == g->w;
	}
	free(row);
	return (fclose(f) == 0) && ok;
}

static BOOL gfx_command(rtPeerContext* c, const char* line)
{
	rtGfx* g = of(c);
	unsigned x = 0, y = 0, w = 0, h = 0, dx = 0, dy = 0, rgb = 0, n = 0;
	char word[16] = { 0 }, path[900] = { 0 }, extra[2] = { 0 };
	const char* what = strncmp(line, "gfx ", 4) == 0 ? line + 4 : "";
	if (!offered || !g || !g->confirmed || g->failed || !g->ref)
	{
		rt_say("connection %u: %s: the graphics pipeline isn't up (%s)", c->id, line,
		       !offered          ? "no --gfx"
		       : !g || !g->tried ? "not opened yet"
		       : g->failed       ? "the channel failed"
		                         : "no capabilities confirmed");
		return TRUE;
	}
	BOOL ok = TRUE;
	const UINT32 frame = g->frame;
	if (sscanf(what, "fill %u %u %u %u %6x %1s", &x, &y, &w, &h, &rgb, extra) == 5 &&
	    inside(g, x, y, w, h))
	{
		const BYTE bgrx[4] = { (BYTE)rgb, (BYTE)(rgb >> 8), (BYTE)(rgb >> 16), 0xFF };
		ref_fill(g, x, y, w, h, bgrx);
		const RECTANGLE_16 r = { (UINT16)x, (UINT16)y, (UINT16)(x + w), (UINT16)(y + h) };
		ok = start_frame(g) && (g->broken || send_fill(g, &r, 1, bgrx)) && end_frame(g);
	}
	else if ((sscanf(what, "move %u %u %u %u %u %u %1s", &x, &y, &w, &h, &dx, &dy, extra) == 6 ||
	          sscanf(what, "cache %u %u %u %u %u %u %1s", &x, &y, &w, &h, &dx, &dy, extra) == 6) &&
	         inside(g, x, y, w, h) && inside(g, dx, dy, w, h))
	{
		const BOOL move = what[0] == 'm';
		ok = ref_copy(g, x, y, w, h, dx, dy) && start_frame(g);
		const RECTANGLE_16 r = { (UINT16)x, (UINT16)y, (UINT16)(x + w), (UINT16)(y + h) };
		RDPGFX_POINT16 to = { .x = (INT16)dx, .y = (INT16)dy };
		if (ok && !g->broken && move)
		{
			RDPGFX_SURFACE_TO_SURFACE_PDU pdu = { .surfaceIdSrc = SURFACE, .surfaceIdDest = SURFACE,
				                                  .rectSrc = r, .destPtsCount = 1, .destPts = &to };
			ok = g->gfx->SurfaceToSurface(g->gfx, &pdu) == CHANNEL_RC_OK;
		}
		else if (ok && !g->broken)
		{
			RDPGFX_SURFACE_TO_CACHE_PDU in = { .surfaceId = SURFACE, .cacheKey = frame,
				                               .cacheSlot = CACHE_SLOT, .rectSrc = r };
			RDPGFX_CACHE_TO_SURFACE_PDU out = { .cacheSlot = CACHE_SLOT, .surfaceId = SURFACE,
				                                .destPtsCount = 1, .destPts = &to };
			ok = g->gfx->SurfaceToCache(g->gfx, &in) == CHANNEL_RC_OK &&
			     g->gfx->CacheToSurface(g->gfx, &out) == CHANNEL_RC_OK;
		}
		ok = ok && end_frame(g);
	}
	else if (sscanf(what, "codec %15s %1s", word, extra) == 1)
	{
		int k = -1;
		for (int i = 0; i < 3; i++)
			if (strcmp(word, codec_names[i]) == 0)
				k = i;
		if (k < 0)
			rt_say("connection %u: %s: unknown codec", c->id, line);
		else if (k == AVC420 && !g->avc)
			rt_say("connection %u: %s: not allowed by the client's capabilities", c->id, line);
		else if (k == AVC420 && strncmp(h264_encoder(), "none", 4) == 0)
			rt_say("connection %u: %s: no H.264 encoder (%s)", c->id, line, h264_encoder());
		else
		{
			g->codec = (enum codec)k;
			rt_say("connection %u: %s", c->id, line);
		}
		return TRUE;
	}
	else if (sscanf(what, "image %u %u %u %u %u %1s", &x, &y, &w, &h, &n, extra) >= 4 &&
	         !extra[0] && inside(g, x, y, w, h))
	{
		ref_image(g, x, y, w, h, n);
		const RECTANGLE_16 r = { (UINT16)x, (UINT16)y, (UINT16)(x + w), (UINT16)(y + h) };
		ok = start_frame(g) && send_pixels(g, &r) && end_frame(g);
	}
	else if (sscanf(what, "picture %899s %1s", path, extra) == 1)
	{
		if (!ref_picture(g, path, &w, &h))
		{
			rt_say("connection %u: gfx picture %s: no P6 picture that fits the %" PRIu32 "x%" PRIu32
			       " surface",
			       c->id, path, g->w, g->h);
			return TRUE;
		}
		const RECTANGLE_16 r = { 0, 0, (UINT16)w, (UINT16)h };
		ok = start_frame(g) && send_pixels(g, &r) && end_frame(g);
	}
	else if (sscanf(what, "qp %u %1s", &n, extra) == 1 && n <= 51)
	{
#ifdef RT_WITH_AVCODEC
		g->qp = n + 1;
		enc_free(g);
#endif
		rt_say("connection %u: %s", c->id, line);
		return TRUE;
	}
	else if (strcmp(what, "redraw") == 0)
	{
		const RECTANGLE_16 r = { 0, 0, (UINT16)g->w, (UINT16)g->h };
		ok = start_frame(g) && send_pixels(g, &r) && end_frame(g);
	}
	else if (sscanf(what, "play %u %u %1s", &n, &w, extra) >= 1 && !extra[0] && n > 0 && n <= 3600)
	{
		play_stop(g, " (another play)");
		g->fps = (w > 0 && w <= 120) ? w : 30;
		g->play_start = g->sec_ms = g->next_ms = now_ms();
		g->play_end = g->play_start + 1000ull * n;
		g->off = FALSE;
		g->p_sent = g->p_acked = g->p_held = g->s_sent = g->s_acked = g->s_held = 0;
		g->p_max = g->s_max = in_flight(g);
		g->holding = FALSE;
		g->last_ack_ms = 0;
		if (!(g->ticker_stop = CreateEvent(NULL, TRUE, FALSE, NULL)) ||
		    !(g->ticker = CreateThread(NULL, 0, ticker_main, g, 0, NULL)))
		{
			play_stop(g, "");
			rt_say("connection %u: %s: no ticker thread", c->id, line);
			return TRUE;
		}
		g->playing = TRUE;
		rt_say("connection %u: %s: playing (%s, %" PRIu32 " frames a second)", c->id, line,
		       codec_names[g->codec], g->fps);
		return TRUE;
	}
	else if (strcmp(what, "stop") == 0)
	{
		const BOOL was = g->playing;
		play_stop(g, " (stopped)");
		rt_say("connection %u: gfx stop%s", c->id, was ? "" : ": nothing playing");
		return TRUE;
	}
	else if (strcmp(what, "stats") == 0)
	{
		rt_say("connection %u: gfx stats: %" PRIu64 " frames sent, %" PRIu64
		       " acknowledged, %" PRIu64 " in flight (at most %" PRIu64 "), last queue depth %" PRIu32,
		       c->id, g->sent, g->acked, in_flight(g), g->max_in_flight, g->last_queue);
		return TRUE;
	}
	else if (sscanf(what, "dump %899s %1s", path, extra) == 1)
	{
		if (dump(g, path))
			rt_say("connection %u: gfx dump %s: %" PRIu32 "x%" PRIu32 " written", c->id, path, g->w,
			       g->h);
		else
			rt_say("connection %u: gfx dump %s: writing failed", c->id, path);
		return TRUE;
	}
	else if (sscanf(what, "break %3s %1s", word, extra) == 1 &&
	         (strcmp(word, "on") == 0 || strcmp(word, "off") == 0))
	{
		g->broken = strcmp(word, "on") == 0;
		rt_say("connection %u: %s", c->id, line);
		return TRUE;
	}
	else if (strcmp(what, "bad") == 0)
	{
		const RECTANGLE_16 r = { 0, 0, 8, 8 };
		RDPGFX_SOLID_FILL_PDU fill = { .surfaceId = SURFACE + 1, .fillRectCount = 1,
			                           .fillRects = (RECTANGLE_16*)&r };
		ok = start_frame(g) && g->gfx->SolidFill(g->gfx, &fill) == CHANNEL_RC_OK && end_frame(g);
	}
	else if (sscanf(what, "acks %6s %1s", word, extra) == 1 &&
	         (strcmp(word, "count") == 0 || strcmp(word, "ignore") == 0))
	{
		g->ignore_acks = strcmp(word, "ignore") == 0;
		rt_say("connection %u: %s", c->id, line);
		return TRUE;
	}
	else if (sscanf(what, "suppress %6s %1s", word, extra) == 1 &&
	         (strcmp(word, "honour") == 0 || strcmp(word, "ignore") == 0))
	{
		g->ignore_suppress = strcmp(word, "ignore") == 0;
		rt_say("connection %u: %s", c->id, line);
		return TRUE;
	}
	else if (sscanf(what, "caps %6s %1s", word, extra) == 1 &&
	         (strcmp(word, "honour") == 0 || strcmp(word, "ignore") == 0))
	{
		g->ignore_caps = strcmp(word, "ignore") == 0;
		rt_say("connection %u: %s", c->id, line);
		return TRUE;
	}
	else
	{
		rt_say("connection %u: %s: not understood, or outside the %" PRIu32 "x%" PRIu32 " desktop",
		       c->id, line, g->w, g->h);
		return TRUE;
	}
	rt_say("connection %u: %s %s (frame %" PRIu32 ")%s", c->id, line, ok ? "sent" : "failed",
	       frame, g->broken ? " (broken: not as the reference)" : "");
	return TRUE;
}

static void gfx_free(rtPeerContext* c)
{
	rtGfx* g = of(c);
	if (!g)
		return;
	play_stop(g, " (the connection ended)");
	rdpgfx_server_context_free(g->gfx);
	freerdp_bitmap_planar_context_free(g->planar);
#ifdef RT_WITH_AVCODEC
	enc_free(g);
#endif
	free(g->ref);
	free(g);
	c->m[RT_GFX] = NULL;
}

const rtModule rt_gfx_module = { .name = "graphics",
	                             .words = "gfx",
	                             .option = gfx_option,
	                             .init = gfx_init,
	                             .settings = gfx_settings,
	                             .post_connect = gfx_post_connect,
	                             .poll = gfx_poll,
	                             .command = gfx_command,
	                             .free = gfx_free };
