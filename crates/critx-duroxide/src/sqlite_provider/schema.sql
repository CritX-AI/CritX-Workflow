CREATE TABLE critx_history(singleton INTEGER PRIMARY KEY CHECK(singleton=1),namespace TEXT NOT NULL,binding TEXT NOT NULL);
CREATE TABLE critx_ledger(id TEXT PRIMARY KEY,revision INTEGER NOT NULL,digest TEXT NOT NULL,body BLOB NOT NULL);
CREATE TABLE critx_objects(digest TEXT PRIMARY KEY,body BLOB NOT NULL);
CREATE TABLE critx_requests(request TEXT PRIMARY KEY,intent TEXT NOT NULL,receipt BLOB NOT NULL);
CREATE TABLE critx_outbox(instance TEXT PRIMARY KEY,binding BLOB NOT NULL,
    phase TEXT NOT NULL CHECK(phase IN ('reserved','sending','acknowledged','unknown')),
    fence INTEGER NOT NULL DEFAULT 0,payload TEXT NOT NULL,budget BLOB NOT NULL);
CREATE TABLE round_journal(round TEXT,sequence INTEGER,digest TEXT NOT NULL,body BLOB NOT NULL,PRIMARY KEY(round,sequence));
CREATE TABLE round_slots(slot TEXT PRIMARY KEY,round TEXT NOT NULL,genesis TEXT NOT NULL);
CREATE TABLE round_starts(round TEXT PRIMARY KEY,genesis TEXT NOT NULL);

CREATE TABLE instances(id TEXT PRIMARY KEY,name TEXT NOT NULL,version TEXT NOT NULL,parent TEXT,
    current INTEGER NOT NULL,created INTEGER NOT NULL,updated INTEGER NOT NULL,
    custom TEXT,custom_version INTEGER NOT NULL DEFAULT 0);
CREATE INDEX children ON instances(parent);
CREATE TABLE executions(instance TEXT REFERENCES instances(id) ON DELETE CASCADE,
    execution INTEGER,pin TEXT,status TEXT NOT NULL DEFAULT 'Running',output TEXT,
    started INTEGER NOT NULL,completed INTEGER,PRIMARY KEY(instance,execution));
CREATE TABLE history(instance TEXT,execution INTEGER,event INTEGER,body BLOB NOT NULL,
    PRIMARY KEY(instance,execution,event));
CREATE TABLE kv(instance TEXT,key TEXT,value TEXT,updated INTEGER NOT NULL,PRIMARY KEY(instance,key));
CREATE TABLE kv_base(instance TEXT,key TEXT,value TEXT,updated INTEGER NOT NULL,PRIMARY KEY(instance,key));

-- Each fetch stamps exactly the visible batch. Arrivals during a turn have no token.
CREATE TABLE queue(seq INTEGER PRIMARY KEY,instance TEXT NOT NULL,worker INTEGER NOT NULL,
    body BLOB NOT NULL,visible INTEGER NOT NULL,token TEXT,expiry INTEGER NOT NULL DEFAULT 0,
    attempts INTEGER NOT NULL DEFAULT 0,session TEXT,tag TEXT,execution INTEGER,activity INTEGER,
    start INTEGER NOT NULL DEFAULT 0,timer INTEGER NOT NULL DEFAULT 0);
CREATE INDEX due ON queue(worker,visible);
CREATE INDEX batch ON queue(instance,worker,visible);
CREATE INDEX leases ON queue(token);
CREATE TABLE sessions(id TEXT PRIMARY KEY,owner TEXT NOT NULL,expiry INTEGER NOT NULL,active INTEGER NOT NULL);
CREATE TABLE round_objects(digest TEXT PRIMARY KEY,body BLOB NOT NULL);
CREATE TABLE missions(request TEXT PRIMARY KEY,instance TEXT NOT NULL UNIQUE,binding TEXT NOT NULL,
    intent BLOB NOT NULL,state TEXT NOT NULL,queued INTEGER NOT NULL DEFAULT 0,steer TEXT,
    waiting TEXT,revision INTEGER,until_ms INTEGER,signalled INTEGER NOT NULL DEFAULT 0);
CREATE TABLE mission_events(cursor INTEGER PRIMARY KEY AUTOINCREMENT,instance TEXT NOT NULL,state TEXT NOT NULL,receipt TEXT);
CREATE INDEX mission_watch ON mission_events(instance,cursor);
CREATE TABLE mission_boundaries(instance TEXT,position INTEGER,woken INTEGER,input TEXT NOT NULL,
    result TEXT NOT NULL,PRIMARY KEY(instance,position,woken));
CREATE TABLE mission_effects(instance TEXT,position INTEGER,job INTEGER,fence TEXT NOT NULL UNIQUE,
    owner TEXT NOT NULL,receipt TEXT,verdict TEXT,PRIMARY KEY(instance,position,job));
CREATE TABLE mission_receipts(digest TEXT PRIMARY KEY,body BLOB NOT NULL);
CREATE TABLE mission_checkpoints(digest TEXT PRIMARY KEY,instance TEXT NOT NULL,position INTEGER NOT NULL,UNIQUE(instance,position));
CREATE TABLE mission_worktrees(worktree TEXT PRIMARY KEY,first_instance TEXT NOT NULL);
CREATE TABLE worktree_holds(worktree TEXT PRIMARY KEY,fence TEXT NOT NULL UNIQUE,pid INTEGER,incarnation TEXT);
CREATE TABLE projections(capture TEXT,boundary TEXT,receipt TEXT NOT NULL,PRIMARY KEY(capture,boundary));
