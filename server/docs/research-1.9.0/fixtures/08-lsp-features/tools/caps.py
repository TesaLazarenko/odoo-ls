import sys, os, json
sys.path.insert(0, os.path.dirname(__file__))
from start import start
c, init, texts = start([])
print(json.dumps(init.get("result", init)["capabilities"], indent=1))
c.close()
