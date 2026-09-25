# Prioritize user-requested tool work

Miso gives user-requested File Reference reads non-preemptive priority over
queued Provider-requested tools because explicit Steering should be prepared
ahead of speculative model work. Priority never interrupts running work or a
mutation commit, but it deliberately permits user reads to leapfrog calls that
were admitted earlier; Provider history order remains unchanged even when tool
execution is interleaved.
