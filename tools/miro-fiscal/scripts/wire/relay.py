from http.server import BaseHTTPRequestHandler,HTTPServer
import base64,hmac,os,subprocess as sp,json,pathlib
d=pathlib.Path(__file__).parent
n=os.environ['KKT_TEST_CONTAINER']
assert n.startswith('miro-test-kkt-')
assert sp.check_output(['docker','inspect','--format','{{.HostConfig.NetworkMode}}',n+'-db']).strip()==b'none'
def query(q):
 return sp.check_output(['docker','exec','-i',n+'-db','psql','-U','postgres','-XAt','-v','ON_ERROR_STOP=1'],input=q.encode()).decode()
body=json.loads((d/'../../probe/build/preview/preview.json').read_text())['receipt']
body['email']='test@example.invalid'
query("""
BEGIN;
INSERT INTO orders (id,buyer_id,total_kopecks,provider,status,fiscal_receipt_status,paid_at) SELECT '00000000-0000-4000-8000-000000000001',id,1000,'cloudpayments','paid','submitted',now() FROM users LIMIT 1;
INSERT INTO cloudpayments_orders(order_id,smoke,is_test,email,terminal_public_id,fiscal_source)
 VALUES('00000000-0000-4000-8000-000000000001',true,false,'demo@example.invalid','isolated','mspos');
UPDATE mspos_control SET mode='mspos';
UPDATE orders SET external_payment_id='775551',fiscal_receipt_payload=jsonb_build_object('cloudpayments',jsonb_build_object('customerReceipt',convert_from(decode('"""+json.dumps(body,ensure_ascii=False).encode().hex()+"""','hex'),'utf8')::jsonb)) WHERE id='00000000-0000-4000-8000-000000000001';
INSERT INTO order_items(order_id,module_id,seller_id,qty,unit_price_kopecks,line_total_kopecks,platform_fee_kopecks,seller_net_kopecks,builtin_license,activation_mode,pending_slots,sale_legal_model)
 SELECT '00000000-0000-4000-8000-000000000001',id,seller_id,1,1000,1000,0,1000,false,'deferred',1,'direct_platform' FROM modules LIMIT 1;
INSERT INTO mspos_jobs(order_id,operation,kind,amount,body)
 SELECT order_id,'sale','Income',1000,convert_from(decode('"""+json.dumps(body,ensure_ascii=False).encode().hex()+"""','hex'),'utf8')::jsonb FROM cloudpayments_orders WHERE fiscal_source='mspos';
COMMIT;
""")
class Handler(BaseHTTPRequestHandler):
 def do_POST(self):
  if self.path!='/webhooks/mspos' or self.headers.get("Authorization")!="Bearer "+'1'*64:return self.send_error(403)
  data=self.rfile.read(int(self.headers['Content-Length']))
  v=sp.check_output(['docker','exec','-i',n+'-site','curl','-sS','-H','Host: miropencart.ru','-H','Content-Type: application/json','-H','Authorization: Bearer '+'1'*64,'--data-binary','@-','-w','%{http_code}','http://localhost:8080/webhooks/mspos'],input=data)
  req=json.loads(data)
  if req.get('ofd') and req['proof']['kind']=='Income' and v[-3:]==b'200':
   assert query("select count(*) from order_items where order_id='00000000-0000-4000-8000-000000000001'").strip()=='1'
   payload=b'InvoiceId=00000000-0000-4000-8000-000000000001&TransactionId=775552&PaymentTransactionId=775551&OperationType=Refund&Amount=10.00&Currency=RUB&TestMode=0'
   signature=base64.b64encode(hmac.digest(b'isolated-fake',payload,'sha256')).decode()
   result=sp.check_output(['docker','exec','-i',n+'-site','curl','-fsS','-H','Host: miropencart.ru','-H','Content-HMAC: '+signature,'--data-binary','@-','http://localhost:8080/webhooks/cloudpayments/refund'],input=payload)
   assert json.loads(result)['code']==0
  self.send_response(int(v[-3:]));self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(v)-3));self.end_headers();self.wfile.write(v[:-3])
HTTPServer(('127.0.0.1',17861),Handler).serve_forever()
