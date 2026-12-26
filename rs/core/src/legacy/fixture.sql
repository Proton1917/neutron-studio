INSERT INTO assistant(id,name,emoji,settings,order_key,created_at,updated_at)
VALUES('assistant','数学家','📐','{}','a0',1,1);

INSERT INTO topic(id,name,assistant_id,active_node_id,order_key,last_activity_at,created_at,updated_at,deleted_at)
VALUES ('topic','矩形覆盖','assistant','answer','a0',5,1,5,NULL),
       ('orphan','已归档的独立话题',NULL,NULL,'a1',1,1,1,7);

INSERT INTO message(id,parent_id,topic_id,role,status,siblings_group_id,created_at,updated_at,message_snapshot,data)
VALUES ('root',NULL,'topic','root','success',0,1,1,NULL,'{"parts":[]}'),
       ('question','root','topic','user','success',0,2,2,NULL,
        '{"parts":[{"type":"text","text":"$5 \\times 5$ 方格的矩形覆盖。"},{"type":"file","filename":"方格.txt","url":"file:///unused"}]}'),
       ('answer','question','topic','assistant','success',1,3,3,
        '{"name":"数学家","model":{"name":"旧模型","id":"old","provider":"example"}}',
        '{"parts":[{"type":"reasoning","text":"逐一枚举。"},{"type":"tool-python","state":"output-available","input":{"code":"print(7)"},"output":{"stdout":"7"},"toolCallId":"call-1"},{"type":"text","text":"最少需要 $7$ 个。"}]}'),
       ('alternative','question','topic','assistant','paused',1,4,4,NULL,
        '{"parts":[{"type":"dynamic-tool","toolName":"python","toolCallId":"call-2","input":{},"errorText":"已取消","state":"output-error"}]}'),
       ('more','alternative','topic','user','success',0,5,5,NULL,
        '{"parts":[{"type":"text","text":"请解释。"}]}');
