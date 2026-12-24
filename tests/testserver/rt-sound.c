/**
 * rt-server's module for sound (rdpsnd): the server's end of remote audio, to check the
 * client's playback (scripts/sound-smoke.sh). Licensed as rt-server.c (Apache-2.0).
 *
 * Once the client joined rdpsnd (its static channel), the server offers its formats (16-bit
 * PCM: 44.1 kHz stereo, 48 kHz stereo, 22.05 kHz stereo, 48 kHz mono) and logs the ones the
 * client takes. It plays only when asked ("sound start", or --sound-play): it picks a format
 * of the client's, then sends a block of samples every 20 ms (SendSamples, one Wave or
 * Wave2 PDU a block) from a thread of its own, on a steady clock. The samples are all zero,
 * unless --sound-tone allows a tone (a sine): the smoke script passes it only where the
 * client's sound goes to a sink of the run's own, never to a desktop's speakers.
 *
 * Options (for every connection):
 *   --sound-tone[=HZ]   the tone may be played (440 Hz by default), and is unless told
 *                       otherwise ("sound silence")
 *   --sound-play        play as soon as the client's formats are in, unasked
 *   --sound-format=N    the client's format N (in its list) rather than its first
 *   --sound-block=MS    milliseconds a block (10 to 100; 20 by default)
 * Commands ("sound ...", for the next signed-in connection, or @N's):
 *   sound start         play (once the client's formats are in)
 *   sound stop          stop: the Close PDU, and the stream's summary
 *   sound pause MS      no samples for MS milliseconds, then on (no Close: the client's
 *                       buffer runs dry, as when the network stalls)
 *   sound format N      the client's format N from now on (if playing: Close, then a new
 *                       stream in it)
 *   sound tone|silence  the tone (if --sound-tone allows it) or zeros
 *   sound skew PPM      the server's clock runs this much fast (negative: slow) against
 *                       its true time, as a sound card's drifts: the blocks come that
 *                       much more often
 *   sound status        the summary now
 * Each is answered "connection N: sound: ...", one it can't do too ("...: no ...").
 *
 * What it logs, a line each: the channel opening; the client's version and formats (those
 * of the server's it takes, in its order); the format played and whether a tone or
 * silence; every 5 s while playing what was played and what the client confirmed, with
 * its delay; at a stop the stream's summary ("stopped: played N ms in B blocks, ..."); and
 * at the connection's end the total ("N ms played in all").
 *
 * The client confirms each block twice (FreeRDP's rdpsnd_treat_wave): as it arrives, with
 * the block's own timestamp, and once played (handed to its player), with the timestamp
 * moved on by how long that took plus the delay its player reports (its jitter buffer and
 * the device's). That second confirm's distance from the block's timestamp is the "delay"
 * logged: how long until the client says the block is heard. A block its player never got
 * (FreeRDP's client drops a block that comes too far ahead of its own clock, and confirms
 * blocks with no player as well) is confirmed played all the same, with no delay: those
 * are counted apart ("N with no delay"), the stream's only sign that the client didn't
 * play them.
 *
 * The player thread sends (SelectFormat, SendSamples, Close) itself, against rt-server.h's
 * rule that a module's threads touch the connection only through rt_wake: rdpsnd's PDUs
 * go through WTSVirtualChannelWrite, which only queues them for the channel manager (whose
 * event the connection's loop waits on), and only this thread uses rdpsnd's own output
 * stream. A steady clock needs it: the loop's turns come at no fixed time. Once the client
 * is gone its sends fail ("SendSamples failed", said once) and it stops, until sound_free.
 */
#include <math.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include <winpr/interlocked.h>
#include <winpr/synch.h>
#include <winpr/thread.h>
#include <winpr/sysinfo.h>
#include <winpr/wtsapi.h>

#include <freerdp/codec/audio.h>
#include <freerdp/server/rdpsnd.h>

#include "rt-server.h"

#ifndef M_PI
#define M_PI 3.14159265358979323846
#endif

/* The tone's level: a quarter of full scale (-12 dBFS), well clear of clipping. */
#define TONE_LEVEL 8192.0
/* A summary while playing, this often (ms). */
#define REPORT_MS 5000
/* Further behind than this (ms), the clock starts again rather than sending a burst. */
#define LATE_MS 500
/* The FreeRDP client wraps its timestamps at this (rdpsnd_treat_wave: % UINT16_MAX). */
#define TS_WRAP 65535u
/* A played confirm with less delay than this (ms) is a block no player took: our player's
 * delay is at least the block itself (20 ms) plus the device's. */
#define NO_DELAY_MS 10u
/* confirmed[] of a block not sent in this stream: its confirms are ignored. */
#define NOT_OURS 0xFF

/* The options: set before any connection, only read afterwards. */
static double tone_hz; /* 0: zeros only */
static BOOL play_at_once;
static int first_format; /* the client's format played unless asked otherwise */
static UINT32 block_ms = 20;

/* The formats offered: 16-bit PCM. */
static const struct
{
	UINT32 rate;
	UINT16 channels;
} offered[] = { { 44100, 2 }, { 48000, 2 }, { 22050, 2 }, { 48000, 1 } };
#define OFFERED (sizeof(offered) / sizeof(offered[0]))

/* One stream's figures (from its start to its stop). */
typedef struct
{
	UINT64 frames;   /* sent */
	UINT32 blocks;   /* sent */
	UINT32 confirms; /* all the client's confirms */
	UINT32 played;   /* blocks confirmed as played (the second confirm) */
	UINT32 undelayed; /* of those, with less than NO_DELAY_MS of delay: no player took them */
	UINT32 late_most; /* the player thread's latest wake against a block's due time (ms) */
	UINT32 delay_first, delay_last, delay_most;
	BOOL any_delay;
	/* Since the last report. */
	UINT32 win_min, win_max, win_n;
} rtStream;

typedef struct
{
	rtPeerContext* c;
	RdpsndServerContext* snd;
	CRITICAL_SECTION lock; /* all below, but what `acks` holds */
	/* sent_ts, confirmed and the stream's confirms. The library calls us (a confirm, the
	 * client's formats) with its own lock held, and takes that lock in what we call under
	 * `lock`: so what it calls us with takes only this one, and nothing is called under it. */
	CRITICAL_SECTION acks;
	HANDLE kick;           /* the player thread looks again (reset by it) */
	HANDLE thread;
	BOOL quit;
	volatile LONG ready; /* the client's formats are in (set without the lock) */
	BOOL want;    /* asked to play */
	BOOL playing; /* a format is chosen and blocks go */
	int format;   /* the client's format asked for (-1: the default) */
	int playing_format;
	BOOL tone;
	INT32 skew_ppm;
	UINT64 pause_until_us;
	AUDIO_FORMAT src; /* what the samples are: the played format's rate and channels */
	double phase;
	UINT64 next_us;   /* when the next block is due */
	UINT64 report_us; /* the next summary */
	UINT64 total_ms;  /* played, over every stream */
	UINT16 sent_ts[256];
	BYTE confirmed[256]; /* confirms of each block of this stream, NOT_OURS for others */
	rtStream st;
	BOOL failed; /* sending failed: said once */
} rtSound;

#define S(c) ((rtSound*)(c)->m[RT_SOUND])

static UINT64 now_us(void)
{
	struct timespec t;
	(void)clock_gettime(CLOCK_MONOTONIC, &t);
	return (UINT64)t.tv_sec * 1000000u + (UINT64)t.tv_nsec / 1000u;
}

static void describe(const AUDIO_FORMAT* f, char* out, size_t n)
{
	(void)snprintf(out, n, "%s %" PRIu32 " Hz %" PRIu16 " ch %" PRIu16 " bit",
	               audio_format_get_tag_string(f->wFormatTag), f->nSamplesPerSec, f->nChannels,
	               f->wBitsPerSample);
}

static BOOL sound_option(const char* a)
{
	if (strcmp(a, "--sound-tone") == 0)
	{
		tone_hz = 440.0;
		return TRUE;
	}
	if (strncmp(a, "--sound-tone=", 13) == 0)
	{
		tone_hz = strtod(a + 13, NULL);
		return tone_hz > 0 && tone_hz < 20000;
	}
	if (strcmp(a, "--sound-play") == 0)
	{
		play_at_once = TRUE;
		return TRUE;
	}
	if (strncmp(a, "--sound-format=", 15) == 0)
	{
		first_format = atoi(a + 15);
		return first_format >= 0 && first_format < 256;
	}
	if (strncmp(a, "--sound-block=", 14) == 0)
	{
		block_ms = (UINT32)atoi(a + 14);
		return block_ms >= 10 && block_ms <= 100;
	}
	return FALSE;
}

/* ms of sound in `frames` at `rate`. */
static UINT64 ms_of(UINT64 frames, UINT32 rate)
{
	return rate ? frames * 1000u / rate : 0;
}

/* The stream's figures as they are now; `window`: the delays since the last report start
 * again. */
static rtStream figures(rtSound* s, BOOL window)
{
	EnterCriticalSection(&s->acks);
	const rtStream now = s->st;
	if (window)
		s->st.win_n = 0;
	LeaveCriticalSection(&s->acks);
	return now;
}

/* While playing: what so far, and the delays since the last report. Under the lock. */
static void report(rtSound* s, const char* what)
{
	const rtStream now = figures(s, TRUE);
	const rtStream* t = &now;
	if (t->win_n)
		rt_say("connection %u: sound: %s: played %" PRIu64 " ms, %" PRIu32 " blocks, %" PRIu32
		       " confirms, %" PRIu32 " blocks played, %" PRIu32 " with no delay, delay %" PRIu32
		       " ms (since the last: %" PRIu32 " to %" PRIu32 " ms)",
		       s->c->id, what, ms_of(t->frames, s->src.nSamplesPerSec), t->blocks, t->confirms,
		       t->played, t->undelayed, t->delay_last, t->win_min, t->win_max);
	else
		rt_say("connection %u: sound: %s: played %" PRIu64 " ms, %" PRIu32 " blocks, %" PRIu32
		       " confirms, %" PRIu32 " blocks played, %" PRIu32
		       " with no delay, no delay since the last",
		       s->c->id, what, ms_of(t->frames, s->src.nSamplesPerSec), t->blocks, t->confirms,
		       t->played, t->undelayed);
}

/* The stream's summary. Under the lock, or with the thread gone. */
static void summary(rtSound* s, const char* what)
{
	const rtStream now = figures(s, FALSE);
	const rtStream* t = &now;
	if (t->any_delay)
		rt_say("connection %u: sound: %s: played %" PRIu64 " ms in %" PRIu32 " blocks, %" PRIu32
		       " confirms, %" PRIu32 " blocks played, %" PRIu32 " with no delay, delay first %" PRIu32
		       " ms, last %" PRIu32 " ms, most %" PRIu32 " ms, late at most %" PRIu32 " ms",
		       s->c->id, what, ms_of(t->frames, s->src.nSamplesPerSec), t->blocks, t->confirms,
		       t->played, t->undelayed, t->delay_first, t->delay_last, t->delay_most, t->late_most);
	else
		rt_say("connection %u: sound: %s: played %" PRIu64 " ms in %" PRIu32 " blocks, %" PRIu32
		       " confirms, %" PRIu32 " blocks played, %" PRIu32
		       " with no delay, no delay known, late at most %" PRIu32 " ms",
		       s->c->id, what, ms_of(t->frames, s->src.nSamplesPerSec), t->blocks, t->confirms,
		       t->played, t->undelayed, t->late_most);
}

/* rdpsnd's thread: the client's formats are in. */
static void sound_activated(RdpsndServerContext* snd)
{
	rtSound* s = snd->data;
	char line[800];
	size_t used = 0;
	line[0] = '\0';
	for (UINT16 i = 0; i < snd->num_client_formats && used < sizeof(line) - 80; i++)
	{
		char d[64];
		describe(&snd->client_formats[i], d, sizeof(d));
		used += (size_t)snprintf(line + used, sizeof(line) - used, "%s%u %s", i ? "; " : "",
		                         (unsigned)i, d);
	}
	rt_say("connection %u: sound: client version %u, %u formats: %s", s->c->id,
	       (unsigned)snd->clientVersion, (unsigned)snd->num_client_formats, line);
	(void)InterlockedExchange(&s->ready, TRUE);
	(void)SetEvent(s->kick);
}

/* rdpsnd's thread: a Wave Confirm PDU. */
static UINT sound_confirm(RdpsndServerContext* snd, BYTE block, UINT16 ts)
{
	rtSound* s = snd->data;
	EnterCriticalSection(&s->acks);
	rtStream* t = &s->st;
	/* A block of the stream before (still on its way at a change of format) isn't this
	 * one's, nor is a third confirm. */
	if (s->confirmed[block] >= 2)
	{
		LeaveCriticalSection(&s->acks);
		return CHANNEL_RC_OK;
	}
	t->confirms++;
	/* The second is the played one (see the top). */
	if (++s->confirmed[block] == 2)
	{
		const UINT32 d = ((UINT32)ts + TS_WRAP - s->sent_ts[block]) % TS_WRAP;
		t->played++;
		if (d < NO_DELAY_MS)
		{
			t->undelayed++;
			LeaveCriticalSection(&s->acks);
			return CHANNEL_RC_OK;
		}
		if (!t->any_delay)
			t->delay_first = d;
		t->any_delay = TRUE;
		t->delay_last = d;
		if (d > t->delay_most)
			t->delay_most = d;
		if (!t->win_n || d < t->win_min)
			t->win_min = d;
		if (!t->win_n || d > t->win_max)
			t->win_max = d;
		t->win_n++;
	}
	LeaveCriticalSection(&s->acks);
	return CHANNEL_RC_OK;
}

/* Choose the format and start a stream. Under the lock. */
static BOOL start_stream(rtSound* s)
{
	RdpsndServerContext* snd = s->snd;
	const int want = s->format >= 0 ? s->format : first_format;
	if (want >= snd->num_client_formats)
	{
		rt_say("connection %u: sound: no format %d (the client has %u)", s->c->id, want,
		       (unsigned)snd->num_client_formats);
		s->want = FALSE;
		return FALSE;
	}
	const AUDIO_FORMAT* f = &snd->client_formats[want];
	if (f->wFormatTag != WAVE_FORMAT_PCM || f->wBitsPerSample != 16)
	{
		rt_say("connection %u: sound: format %d isn't 16-bit PCM", s->c->id, want);
		s->want = FALSE;
		return FALSE;
	}
	/* The samples are made in the format sent, so nothing converts them. */
	s->src = *f;
	s->src.cbSize = 0;
	s->src.data = NULL;
	snd->src_format = &s->src;
	snd->latency = block_ms;
	const UINT rc = snd->SelectFormat(snd, (UINT16)want);
	if (rc != CHANNEL_RC_OK)
	{
		rt_say("connection %u: sound: SelectFormat(%d) failed (%u)", s->c->id, want, rc);
		s->want = FALSE;
		return FALSE;
	}
	char d[64];
	describe(f, d, sizeof(d));
	EnterCriticalSection(&s->acks);
	memset(&s->st, 0, sizeof(s->st));
	memset(s->confirmed, NOT_OURS, sizeof(s->confirmed));
	LeaveCriticalSection(&s->acks);
	s->playing = TRUE;
	s->playing_format = want;
	s->failed = FALSE;
	s->phase = 0;
	s->next_us = now_us();
	s->report_us = s->next_us + REPORT_MS * 1000u;
	if (s->tone)
		rt_say("connection %u: sound: playing format %d (%s), a %.0f Hz tone, %" PRIu32
		       " ms blocks",
		       s->c->id, want, d, tone_hz, block_ms);
	else
		rt_say("connection %u: sound: playing format %d (%s), silence, %" PRIu32 " ms blocks",
		       s->c->id, want, d, block_ms);
	return TRUE;
}

/* End the stream with the Close PDU. Under the lock. */
static void stop_stream(rtSound* s, const char* what)
{
	if (!s->playing)
		return;
	s->playing = FALSE;
	const UINT rc = s->snd->Close(s->snd);
	summary(s, what);
	if (rc != CHANNEL_RC_OK)
		rt_say("connection %u: sound: Close failed (%u)", s->c->id, rc);
}

/* One block, timestamped now. Under the lock. Its number and timestamp are written down
 * before it goes, so before its confirm. */
static BOOL send_block(rtSound* s)
{
	const UINT32 rate = s->src.nSamplesPerSec;
	const UINT16 ch = s->src.nChannels;
	const size_t frames = (size_t)rate * block_ms / 1000u;
	INT16* buf = calloc(frames * ch, sizeof(INT16));
	if (!buf)
		return FALSE;
	if (s->tone)
	{
		const double step = 2.0 * M_PI * tone_hz / rate;
		for (size_t i = 0; i < frames; i++)
		{
			const INT16 v = (INT16)lround(TONE_LEVEL * sin(s->phase));
			for (UINT16 k = 0; k < ch; k++)
				buf[i * ch + k] = v;
			s->phase += step;
			if (s->phase >= 2.0 * M_PI)
				s->phase -= 2.0 * M_PI;
		}
	}
	const UINT16 ts = (UINT16)(GetTickCount64() % TS_WRAP);
	/* The library counts on, then sends (FreeRDP 3.34 and later; before, the other way). */
	const BYTE block = (BYTE)(s->snd->block_no + 1);
	EnterCriticalSection(&s->acks);
	s->sent_ts[block] = ts;
	s->confirmed[block] = 0;
	LeaveCriticalSection(&s->acks);
	const UINT rc = s->snd->SendSamples(s->snd, buf, frames, ts);
	free(buf);
	if (rc != CHANNEL_RC_OK)
	{
		if (!s->failed)
			rt_say("connection %u: sound: SendSamples failed (%u)", s->c->id, rc);
		s->failed = TRUE;
		return FALSE;
	}
	s->st.frames += frames;
	s->st.blocks++;
	s->total_ms += ms_of(frames, rate);
	return TRUE;
}

/* The blocks' clock, on a thread of its own. */
static DWORD WINAPI player_main(LPVOID arg)
{
	rtSound* s = arg;
	DWORD wait = INFINITE;
	for (;;)
	{
		(void)WaitForSingleObject(s->kick, wait);
		/* winpr has no auto-reset events (CreateEventA says so): reset here, before the
		 * state is read, so that a kick meanwhile is never lost. */
		(void)ResetEvent(s->kick);
		EnterCriticalSection(&s->lock);
		if (s->quit)
		{
			LeaveCriticalSection(&s->lock);
			break;
		}
		wait = INFINITE;
		if (s->ready)
		{
			if (s->playing && !s->want)
				stop_stream(s, "stopped");
			else if (s->playing && s->format >= 0 && s->format != s->playing_format)
				stop_stream(s, "stopped for another format");
			if (s->want && !s->playing)
				(void)start_stream(s);
		}
		if (s->playing)
		{
			UINT64 now = now_us();
			/* The period, on the server's clock as skewed. */
			const UINT64 period =
			    (UINT64)llround(block_ms * 1000.0 * 1e6 / (1e6 + (double)s->skew_ppm));
			if (now > s->next_us && (now - s->next_us) / 1000u > s->st.late_most)
				s->st.late_most = (UINT32)((now - s->next_us) / 1000u);
			if (now > s->next_us + LATE_MS * 1000u)
			{
				rt_say("connection %u: sound: %" PRIu64 " ms late: the clock starts again",
				       s->c->id, (now - s->next_us) / 1000u);
				s->next_us = now;
			}
			while (s->playing && s->next_us <= now)
			{
				if (s->next_us >= s->pause_until_us && !send_block(s))
					s->playing = s->want = FALSE;
				s->next_us += period;
			}
			if (s->playing && now >= s->report_us)
			{
				report(s, "playing");
				s->report_us += REPORT_MS * 1000u;
			}
			if (s->playing)
			{
				now = now_us();
				wait = s->next_us > now ? (DWORD)((s->next_us - now + 999u) / 1000u) : 0;
			}
		}
		LeaveCriticalSection(&s->lock);
	}
	return 0;
}

static BOOL sound_init(rtPeerContext* c)
{
	rtSound* s = calloc(1, sizeof(*s));
	if (!s)
		return FALSE;
	c->m[RT_SOUND] = s;
	s->c = c;
	s->format = -1;
	s->playing_format = -1;
	s->tone = tone_hz > 0;
	s->want = play_at_once;
	InitializeCriticalSection(&s->lock);
	InitializeCriticalSection(&s->acks);
	return (s->kick = CreateEvent(NULL, TRUE, FALSE, NULL)) != NULL;
}

/* Signed in and shown (again after a reactivation): the channel, once. */
static BOOL sound_activate(rtPeerContext* c)
{
	rtSound* s = S(c);
	if (s->snd || s->thread)
		return TRUE;
	if (!WTSVirtualChannelManagerIsChannelJoined(c->vcm, "rdpsnd"))
	{
		rt_say("connection %u: sound: the client didn't join rdpsnd", c->id);
		return TRUE;
	}
	RdpsndServerContext* snd = rdpsnd_server_context_new(c->vcm);
	if (!snd)
		return FALSE;
	snd->rdpcontext = &c->_p;
	snd->data = s;
	snd->server_formats = calloc(OFFERED, sizeof(AUDIO_FORMAT));
	if (!snd->server_formats)
	{
		rdpsnd_server_context_free(snd);
		return FALSE;
	}
	for (size_t i = 0; i < OFFERED; i++)
	{
		AUDIO_FORMAT* f = &snd->server_formats[i];
		f->wFormatTag = WAVE_FORMAT_PCM;
		f->nChannels = offered[i].channels;
		f->nSamplesPerSec = offered[i].rate;
		f->wBitsPerSample = 16;
		f->nBlockAlign = (UINT16)(2 * f->nChannels);
		f->nAvgBytesPerSec = f->nSamplesPerSec * f->nBlockAlign;
	}
	snd->num_server_formats = OFFERED;
	/* Something to point at until a format is chosen. */
	s->src = snd->server_formats[0];
	snd->src_format = &s->src;
	snd->latency = block_ms;
	snd->Activated = sound_activated;
	snd->ConfirmBlock = sound_confirm;
	s->snd = snd;
	/* Its own thread reads the client's PDUs (and calls the two above). */
	if (snd->Initialize(snd, TRUE) != CHANNEL_RC_OK)
	{
		rt_say("connection %u: sound: the channel didn't open", c->id);
		rdpsnd_server_context_free(snd);
		s->snd = NULL;
		return TRUE;
	}
	if (!(s->thread = CreateThread(NULL, 0, player_main, s, 0, NULL)))
		return FALSE;
	rt_say("connection %u: sound: channel open, %u formats offered, %s", c->id, (unsigned)OFFERED,
	       tone_hz > 0 ? "a tone allowed" : "silence only");
	return TRUE;
}

static BOOL sound_command(rtPeerContext* c, const char* line)
{
	rtSound* s = S(c);
	/* "sound WORD [NUMBER]", nothing after: got is 1 or 2, else 0 (unknown). */
	char word[16] = { 0 };
	long n = 0;
	int got = 0, at = 0;
	if (sscanf(line, "sound %15s%n", word, &at) == 1 && at > 0)
	{
		const char* rest = line + at;
		char* end = NULL;
		while (*rest == ' ' || *rest == '\t')
			rest++;
		got = 1;
		if (*rest)
		{
			n = strtol(rest, &end, 10);
			got = end != rest ? 2 : 0;
			rest = end;
			while (got && (*rest == ' ' || *rest == '\t'))
				rest++;
			if (*rest)
				got = 0;
		}
	}
	if (!s || !s->snd)
	{
		rt_say("connection %u: sound: no sound channel (\"%s\")", c->id, line);
		return TRUE;
	}
	EnterCriticalSection(&s->lock);
	if (got == 1 && strcmp(word, "start") == 0)
	{
		s->want = TRUE;
		rt_say("connection %u: sound: start%s", c->id,
		       s->ready ? "" : " (once the client's formats are in)");
	}
	else if (got == 1 && strcmp(word, "stop") == 0)
	{
		s->want = FALSE;
		rt_say("connection %u: sound: stop%s", c->id, s->playing ? "" : " (not playing)");
	}
	else if (got == 2 && strcmp(word, "pause") == 0 && n > 0 && n <= 60000)
	{
		s->pause_until_us = now_us() + (UINT64)n * 1000u;
		rt_say("connection %u: sound: pause %ld ms%s", c->id, n,
		       s->playing ? "" : " (not playing)");
	}
	else if (got == 2 && strcmp(word, "format") == 0 && n >= 0 && n < 256)
	{
		if (s->ready && n >= s->snd->num_client_formats)
			rt_say("connection %u: sound: no format %ld (the client has %u)", c->id, n,
			       (unsigned)s->snd->num_client_formats);
		else
		{
			s->format = (int)n;
			rt_say("connection %u: sound: format %ld", c->id, n);
		}
	}
	else if (got == 1 && (strcmp(word, "tone") == 0 || strcmp(word, "silence") == 0))
	{
		const BOOL tone = word[0] == 't';
		if (tone && tone_hz <= 0)
			rt_say("connection %u: sound: no tone (not allowed: no --sound-tone)", c->id);
		else
		{
			s->tone = tone;
			rt_say("connection %u: sound: %s", c->id, tone ? "tone" : "silence");
		}
	}
	else if (got == 2 && strcmp(word, "skew") == 0 && n > -100000 && n < 100000)
	{
		s->skew_ppm = (INT32)n;
		rt_say("connection %u: sound: skew %ld ppm", c->id, n);
	}
	else if (got == 1 && strcmp(word, "status") == 0)
	{
		if (s->playing)
			report(s, "status");
		else
			rt_say("connection %u: sound: status: not playing, %" PRIu64 " ms played in all",
			       c->id, s->total_ms);
	}
	else
		rt_say("connection %u: sound: unknown command \"%s\"", c->id, line);
	LeaveCriticalSection(&s->lock);
	(void)SetEvent(s->kick);
	return TRUE;
}

static void sound_free(rtPeerContext* c)
{
	rtSound* s = S(c);
	if (!s)
		return;
	if (s->thread)
	{
		EnterCriticalSection(&s->lock);
		s->quit = TRUE;
		LeaveCriticalSection(&s->lock);
		(void)SetEvent(s->kick);
		(void)WaitForSingleObject(s->thread, INFINITE);
		(void)CloseHandle(s->thread);
	}
	if (s->snd)
	{
		/* Stops its thread first: no confirm comes after. */
		rdpsnd_server_context_free(s->snd);
		if (s->playing)
			summary(s, "ended with the connection");
		rt_say("connection %u: sound: %" PRIu64 " ms played in all", c->id, s->total_ms);
	}
	if (s->kick)
		(void)CloseHandle(s->kick);
	DeleteCriticalSection(&s->lock);
	DeleteCriticalSection(&s->acks);
	free(s);
	c->m[RT_SOUND] = NULL;
}

const rtModule rt_sound_module = {
	.name = "sound",
	.words = "sound",
	.option = sound_option,
	.init = sound_init,
	.activate = sound_activate,
	.command = sound_command,
	.free = sound_free,
};
