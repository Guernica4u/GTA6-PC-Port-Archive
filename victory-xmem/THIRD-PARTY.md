# Third-party notices

## ViceHook

Parts of `crates/victory-loader/src/bench_route.rs` follow ViceHook's script
hook, native-call guard, thread election and spawn implementation
(<https://github.com/0x000NULL/vicehook>, MIT).

MIT License

Copyright (c) 2026 Ethan Aldrich

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

## Native database

The native ids, names and argument layouts in `bench_route.rs` follow the
GTA VI NativeDB from ScriptHook VI
(<https://github.com/modpapi/scripthook-vi>), licensed under CC BY 4.0
(<https://creativecommons.org/licenses/by/4.0/>), as carried by ViceHook's
`sdk/inc/natives.h`. The MIT text above covers ViceHook's own code; the
database is attributed here separately.

## Varied weather

`crates/victory-loader/src/weather.rs` adapts Darner's GPL-3.0 weather module
(<https://github.com/tyr0nsur/Darner/blob/bd9631f6f85b56dd69a0a4f77074162e67ec26cf/crates/darner-loader/src/weather.rs>), credited there to TrustNo1 / Darner,
CNF-Larp and ZiZc3's VI-Patch (<https://github.com/ZiZc3/VI-Patch>).
The six instruction rewrites and their weather arithmetic are retained;
XMEM adds its configuration, benchmark exclusion and explicit rollback checks.
