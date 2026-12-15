---
worth: yes
where: scripts/lib/native.sh:557
added: 2026-12-16
---
# `find_zig` downloads Zig with one try and no time limit

`find_zig` gets Zig from ziglang.org with one `curl` call that has no retry and no time limit. The call runs only
when the vendor root has no Zig, for example when a vendor cache of CI misses. In that case, one 5xx answer fails the
job, and a connection that stalls holds the step until the timeout of the job.

Add `--retry 5 --retry-all-errors --connect-timeout 30 --max-time 600 --retry-max-time 900` to the call. `--max-time`
limits only one try, and `--retry-max-time` stops new tries after 15 minutes. Thus a host that always stalls fails the
step after about 20 minutes, before the 60-minute timeout of the job. Do it together with the next change of
`native.sh`, because each change of that file gives a new key to the vendor caches of all the workflows.
Found by the review of task 2047.
