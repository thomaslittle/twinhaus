import json
import sys
from datetime import datetime, timezone
from pathlib import Path
from aiohttp import web

root = Path(sys.argv[1])
state = {'entity_id':'light.office','state':'on','attributes':{'friendly_name':'Office lights','brightness':255}}
clients = set()
history = []
async def states(request):
    return web.json_response([state])
async def websocket(request):
    ws = web.WebSocketResponse(); await ws.prepare(request); clients.add(ws)
    await ws.send_json({'type':'auth_required','ha_version':'fixture'})
    auth = await ws.receive_json()
    if auth.get('access_token') != 'fixture-token':
        await ws.close(); return ws
    await ws.send_json({'type':'auth_ok','ha_version':'fixture'})
    sub = await ws.receive_json(); await ws.send_json({'id':sub['id'],'type':'result','success':True,'result':None})
    async for message in ws: pass
    clients.discard(ws); return ws
async def service(request):
    if request.headers.get('Authorization') != 'Bearer fixture-token': return web.Response(status=401)
    data = await request.json()
    if data.get('entity_id') not in ('light.office',['light.office']): return web.Response(status=400)
    pct = data.get('brightness_pct')
    if pct is not None: state['attributes']['brightness'] = round(float(pct)*255/100)
    state['state'] = 'off' if request.match_info['service'] == 'turn_off' else 'on'
    history.append({'at': datetime.now(timezone.utc).isoformat(), 'service': request.match_info['service'], 'brightness_pct': pct, 'state': state['state']})
    del history[:-20]
    (root/'state.json').write_text(json.dumps({'brightness_pct':pct,'state':state['state'],'history':history}))
    event={'id':1,'type':'event','event':{'event_type':'state_changed','data':{'new_state':state}}}
    for ws in list(clients): await ws.send_json(event)
    return web.json_response([state])
app=web.Application(); app.router.add_get('/api/states',states); app.router.add_get('/api/websocket',websocket); app.router.add_post('/api/services/light/{service}',service)
async def main():
    runner = web.AppRunner(app)
    await runner.setup()
    site = web.TCPSite(runner, '127.0.0.1', 0)
    await site.start()
    (root / 'port.txt').write_text(str(site._server.sockets[0].getsockname()[1]))
    await asyncio.Event().wait()

import asyncio
asyncio.run(main())
