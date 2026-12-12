SELECT a, b AS x, count(*) FROM t JOIN u ON t.a = u.a WHERE a > 1 AND b LIKE 'x%' GROUP BY a HAVING count(*) > 1 ORDER BY a DESC LIMIT 10 OFFSET 2;
