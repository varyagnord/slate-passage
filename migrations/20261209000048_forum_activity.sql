CREATE INDEX forum_recent_activity ON forum_topics(last_post_at DESC,id DESC) WHERE NOT hidden;
