"""Optional loopback WebDriver captures used by studio_session.py."""
import base64
import json
import shutil
import socket
import subprocess
import tempfile
import time
from urllib.request import Request, urlopen


def capture(directory, name, url, cookie, remark, expected):
    with socket.socket() as listen:
        listen.bind(('127.0.0.1', 0))
        port = listen.getsockname()[1]
    with tempfile.TemporaryDirectory() as profile:
        driver = subprocess.Popen(['chromedriver', f'--port={port}'], stdout=subprocess.DEVNULL)
        base = f'http://127.0.0.1:{port}'
        def wire(method, path, body=None):
            req = Request(base + path, method=method, headers={'Content-Type':'application/json'},
                          data=None if body is None else json.dumps(body).encode())
            with urlopen(req, timeout=15) as reply:
                return json.load(reply)['value']
        sid = None
        try:
            for _ in range(100):
                try:
                    wire('GET', '/status'); break
                except OSError:
                    time.sleep(.05)
            sid = wire('POST','/session',{'capabilities':{'alwaysMatch':{'browserName':'chrome',
                'goog:chromeOptions':{'binary':shutil.which('chromium'),'args':['--no-sandbox','--headless=new',
                    '--disable-background-networking','--no-first-run',f'--user-data-dir={profile}']}}}})['sessionId']
            def call(path,body): return wire('POST',f'/session/{sid}'+path,body)
            def js(script,*args): return call('/execute/sync',{'script':script,'args':args})
            call('/url',{'url':url})
            call('/cookie',{'cookie':{'name':cookie.name,'value':cookie.value,'path':cookie.path,'httpOnly':True}})
            for width,height in [(1366,900),(390,844)]:
                call('/goog/cdp/execute',{'cmd':'Emulation.setDeviceMetricsOverride','params':{'width':width,'height':height,'deviceScaleFactor':1,'mobile':False}})
                call('/refresh',{})
                for _ in range(120):
                    if js('return !!document.querySelector("[data-note]")'): break
                    time.sleep(.04)
                def boxes():
                    return js("""const box=id=>{const {x,y,width,height}=document.getElementById(id).getBoundingClientRect();return [x,y,width,height]};
                        return innerWidth<=760?[box('paper'),box(document.querySelector('.desk').dataset.tab)]:['queue','paper','inspector','timeline'].map(box)""")
                before=boxes()
                if remark:
                    js('document.querySelector(`[data-note="${arguments[0]}"]`).click()',remark)
                elif width==390:
                    js('document.querySelector(`.phone-tabs [data-tab="timeline"]`).click()')
                after=boxes()
                assert before==after,(name,width,before,after)
                with (directory/'layout.jsonl').open('a') as out:
                    print(json.dumps(dict(state=name,width=width,before=before,after=after)),file=out)
                if name=='history-floor': assert js('return document.getElementById("undo").disabled')
                if name=='save-after-publication':
                    assert js("return document.getElementById('actor-label').textContent.includes('1 blocking still open')")
                assert js('return document.body.innerText.includes(arguments[0])', expected), (name,width,expected)
                (directory/f'{width}-{name}.png').write_bytes(base64.b64decode(wire('GET',f'/session/{sid}/screenshot')))
        finally:
            try:
                if sid: wire('DELETE',f'/session/{sid}')
            finally:
                driver.terminate();driver.wait(timeout=10)
