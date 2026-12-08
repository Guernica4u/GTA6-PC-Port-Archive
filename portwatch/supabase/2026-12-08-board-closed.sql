-- 2026-12-08: the board left the site on 2026-11-24, but its functions still let anyone with the public
-- (publishable) key post threads, replies and likes straight to the database, and the posts were publicly
-- readable. Outsiders used that to leave "pentest" probes. This closes the board for good: no public
-- writes, no public reads, and everything already posted is hidden (kept, not deleted).
-- Page views (track_view) and the live count (live_viewers) are untouched.

revoke execute on function public.create_thread(text, text, text, text) from public, anon, authenticated;
revoke execute on function public.create_post(uuid, text, text) from public, anon, authenticated;
revoke execute on function public.set_post_like(uuid, uuid, boolean) from public, anon, authenticated;
revoke execute on function public.board_stats() from public, anon, authenticated;

revoke select on public.threads, public.posts from anon, authenticated;

update public.threads set status = 'hidden' where status <> 'hidden';
update public.posts set status = 'hidden' where status <> 'hidden';
