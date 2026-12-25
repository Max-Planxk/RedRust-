-- CAS covers the entire Rust-validated record, including worker and token.
local tasks, queue, deadlines = KEYS[1], KEYS[2], KEYS[3]
local op, id, raw, candidate = ARGV[1], ARGV[2], ARGV[3], ARGV[4]
if redis.call('HGET', tasks, id) ~= raw then return nil end
local old = cjson.decode(raw)
local next_record = cjson.decode(candidate)
local view = next_record.view
local score = tonumber(redis.call('ZSCORE', deadlines, id))
local t = redis.call('TIME')
local now = t[1]*1000 + math.floor(t[2]/1000)
local deadline

if op == 'claim' then
    if redis.call('LINDEX', queue, 0) ~= id then return nil end
    assert(old.view.status == 'Pending' and not score)
    assert(redis.acl_check_cmd('LPOP', queue))
    deadline = now + view.lease_expires_at_ms
    view.lease_expires_at_ms = deadline
elseif op == 'promote' then
    assert(old.view.status == 'Pending' and score and score == old.view.retry_at_ms)
    if score > now then return nil end
    assert(not redis.call('LPOS', queue, id))
    assert(redis.acl_check_cmd('RPUSH', queue, id))
else
    assert(op == 'complete' or op == 'expire')
    assert(old.view.status == 'Running' and old.claim_token ~= cjson.null)
    assert(score and score == old.view.lease_expires_at_ms)
    -- Completion and expiry use complementary boundaries, even between scans.
    if (op == 'expire') ~= (score <= now) then return nil end
    if view.retry_at_ms ~= cjson.null then
        deadline = now + view.retry_at_ms
        view.retry_at_ms = deadline
    end
end

-- Finish encoding and checking permissions before the first mutation.
if deadline then
    assert(redis.acl_check_cmd('ZADD', deadlines, deadline, id))
    candidate = cjson.encode(next_record)
else
    assert(redis.acl_check_cmd('ZREM', deadlines, id))
end
redis.call('HSET', tasks, id, candidate)
if deadline then
    redis.call('ZADD', deadlines, deadline, id)
else
    redis.call('ZREM', deadlines, id)
end
if op == 'claim' then redis.call('LPOP', queue) end
if op == 'promote' then redis.call('RPUSH', queue, id) end
return candidate
