UPDATE OR IGNORE t SET a = a + 1, b = 'y' WHERE rowid = 3 RETURNING *;
