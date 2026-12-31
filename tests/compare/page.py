#!/usr/bin/env python3
"""compare-rdp.sh --windows' desktop: a page that Windows shows full screen, with the marks
tests/compare/watch.c looks for, laid out on 1280x720 and enlarged to the screen's width.

    page.py PORT FOLDER

It serves FOLDER's video.mp4 and text.mp4 on this computer alone (QEMU's guests reach it as
10.0.2.2), and what FOLDER/state holds: "video", "text" or "quiet", which the page asks for
and follows. Each time the page's size or what it plays changes, a line says so: "page: 1920x1080
video playing shown"."""
import http.server, os, sys

port, folder = int(sys.argv[1]), sys.argv[2]
PAGE = b"""<!doctype html><meta charset=utf-8><title>compare</title><style>
html,body{margin:0;height:100%;overflow:hidden;background:#205080;cursor:default}
#all{position:absolute;left:0;top:0;width:1280px;height:720px;transform-origin:0 0}
video{position:absolute;left:0;top:0;width:1280px;height:720px;display:none}
#mark{position:absolute;left:0;top:0;width:48px;height:24px;background:#f0f}
#answer{position:absolute;left:1100px;top:580px;width:160px;height:120px;background:#0ff}
</style><div id=all><video id=video src=/video.mp4 muted loop preload=auto></video>
<video id=text src=/text.mp4 muted loop preload=auto></video><div id=mark></div><div id=answer></div></div><script>
const $=id=>document.getElementById(id);let yellow=false,state='';
const fit=()=>{$('all').style.transform='scale('+innerWidth/1280+')'};onresize=fit;fit();
onkeydown=e=>{if(e.repeat||e.key!='a')return;yellow=!yellow;$('answer').style.background=yellow?'#ff0':'#0ff'};
const d=()=>Math.round(innerWidth*devicePixelRatio)+'x'+Math.round(innerHeight*devicePixelRatio);
const tick=async()=>{try{
 const v=$(state);const on=v?(!v.paused&&v.readyState>2?'playing':'waiting'):'still';const seen=document.hidden?'hidden':'shown';
 const s=(await(await fetch('/state?'+d()+'+'+(state||'none')+'+'+on+'+'+seen,{cache:'no-store'})).text()).trim();
 if(s!=state){state=s;for(const n of['video','text']){const on=n==s;$(n).style.display=on?'block':'none';on?0:$(n).pause()}}
 const p=$(state);if(p&&p.paused)p.play().catch(()=>0)}catch(e){}setTimeout(tick,400)};tick();
</script>"""
said = None


class H(http.server.SimpleHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def reply(self, body, kind):
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        global said
        path, _, query = self.path.partition("?")
        if path == "/":
            return self.reply(PAGE, "text/html")
        if path == "/state":
            if query != said and len(query) < 60 and all(c.isalnum() or c == "+" for c in query):
                said = query
                print("page: " + query.replace("+", " "), flush=True)
            return self.reply(open(os.path.join(folder, "state"), "rb").read(), "text/plain")
        if path not in ("/video.mp4", "/text.mp4"):
            return self.send_error(404)
        # (With ranges: a player that loops asks for the start again.)
        data = films[path]
        start, end, r = 0, len(data) - 1, self.headers.get("Range", "")
        if r.startswith("bytes="):
            a, _, b = r[6:].partition("-")
            if a.isdigit():
                start, end = int(a), min(int(b), end) if b.isdigit() else end
        if start > end:
            return self.send_error(416)
        self.send_response(206 if r else 200)
        self.send_header("Content-Type", "video/mp4")
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Cache-Control", "max-age=3600")
        if r:
            self.send_header("Content-Range", "bytes %d-%d/%d" % (start, end, len(data)))
        self.send_header("Content-Length", str(end - start + 1))
        self.end_headers()
        try:
            self.wfile.write(data[start:end + 1])
        except (BrokenPipeError, ConnectionResetError):
            pass


films = {"/" + n: open(os.path.join(folder, n), "rb").read() for n in ("video.mp4", "text.mp4")}
http.server.ThreadingHTTPServer(("127.0.0.1", port), H).serve_forever()
