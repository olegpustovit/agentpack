-- Local outbox attachments are cleared once the reply is delivered.
ALTER TABLE agent_tasks ADD COLUMN result_images BLOB;
