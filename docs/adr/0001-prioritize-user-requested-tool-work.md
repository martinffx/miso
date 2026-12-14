# Prioritize user-requested tool work

Miso gives user-requested File Reference reads non-preemptive priority over
queued Provider-requested tools because explicit Steering should be prepared
ahead of speculative model work. Priority never interrupts running work or a
mutation commit, but it deliberately permits user reads to leapfrog calls that
were admitted earlier; Provider history order remains unchanged even when tool
execution is interleaved.

User Shell Calls, run from a Shell Draft, are user-requested tool work too and
take the same priority. Because the user typed the command, they skip the
approval gate and Permission Rules and run in every Mode, including plan; the
cost is that a mistyped command runs unconfirmed, as it would in a terminal.
