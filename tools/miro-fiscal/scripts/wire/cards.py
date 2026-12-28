"""Run only at the end of the network-isolated wire fixture. No payment API calls."""
import base64
import datetime
import hmac
import json
import os
import re
import subprocess as sp
import uuid

name = os.environ["KKT_TEST_CONTAINER"]
assert re.fullmatch("miro-test-kkt-[0-9a-f]{16}", name)
assert sp.check_output(["docker", "inspect", "-f", "{{.HostConfig.NetworkMode}}", name+"-db"]).strip() == b"none"


def sql(q):
    return sp.check_output(["docker","exec","-i",name+"-db","psql","-U","postgres","-XAtq","-v","ON_ERROR_STOP=1"], input=q.encode()).decode().strip()


def post(endpoint, data, headers):
    cmd = ["docker","exec","-i",name+"-site","curl","-sS","-H","Host: miropencart.ru"]
    for h in headers:
        cmd.extend(["-H",h])
    return sp.check_output(cmd+["--data-binary","@-","-w","%{http_code}","http://localhost:8080/webhooks/"+endpoint],input=data)


def event(kind, fields, status=200):
    data = f"InvoiceId={deal}&AccountId={buyer}&Currency=RUB&TestMode=0&{fields}".encode()
    sig = base64.b64encode(hmac.digest(b"isolated-fake",data,"sha256")).decode()
    response = post("cloudpayments/"+kind,data,["Content-HMAC: "+sig])
    assert int(response[-3:]) == status, response[:200]
    if status == 200:
        assert json.loads(response[:-3])["code"] == 0


def device(**data):
    response = post("mspos",json.dumps(data).encode(),["Authorization: Bearer "+"1"*64,"X-Miro-Exchange: 1","Content-Type: application/json"])
    assert response[-3:] == b"200", response[:200]
    return json.loads(response[:-3])


def check_receipt(fd, amount, kind, method):
    sql("UPDATE mspos_control SET terminal='isolated',alive_until=now()+interval '20 seconds',agent_sdk=true,exchange_sdk=true")
    task = device(action="pull")["task"]
    assert task and task["source"]=="mspos-exchange-v1"
    assert task["amount"]==amount and task["kind"]==kind
    item=task["receipt"]["Items"][0]
    assert item["method"]==method and item["object"]==3 and item["AgentSign"]==64
    stamp=datetime.datetime.now(datetime.timezone(datetime.timedelta(hours=3))).isoformat()
    proof=dict(fn="0000000000000001",registration="0000000000000002",fd=fd,fp=fd+77,kind=kind,amount=amount,timestamp=stamp)
    for _ in range(2):
        assert device(action="confirm",id=task["id"],proof=proof,ofd=True)["recorded"]


deal, buyer, seller = uuid.uuid4(), uuid.uuid4(), uuid.uuid4()
sql(f"""
BEGIN;
SET LOCAL session_replication_role=replica;
INSERT INTO exchange_deals(id,deal_number,buyer_id,executor_id,title,settlement_channel,fee_tier,gross_kopecks,applied_fee_bps,platform_fee_kopecks,executor_net_kopecks,status)
 VALUES('{deal}','WIRE','{buyer}','{seller}','Test','b2c_cloudpayments_54fz','standard',100003,1000,10000,90003,'awaiting_funding');
INSERT INTO exchange_milestones(deal_id,position,title,amount_kopecks) VALUES('{deal}',1,'Test',100003);
INSERT INTO exchange_card_orders(deal_id,agreement_id,mandate,terminal,amount,receipt,pay_url,checked_tx)
 VALUES('{deal}',uuidv7(),'test','isolated',100003,jsonb_build_object('email','test@example.org','Items',jsonb_build_array(jsonb_build_object(
 'AgentSign',64,'PurveyorData',jsonb_build_object('Inn','1234567890'),'method',1,'object',3))),'https://orders.cloudpayments.ru/test','77711');
COMMIT;
""")
payment="TransactionId=77711&OperationType=Payment&Amount=1000.03&Status=Completed"
event("pay",payment.replace("1000.03","1000.02"),409)
event("pay",payment.replace("77711","77710"),409)
event("pay",payment)
event("pay",payment)
check_receipt(121,100003,"Income",1)
sql(f"""INSERT INTO exchange_settlement_queue(deal_id,buyer_refund,executor_net,platform_fee)
VALUES('{deal}',30001,63002,7000)""")
check_receipt(122,70002,"Income",4)
refund="TransactionId=77712&PaymentTransactionId=77711&OperationType=Refund&Amount=300.01"
event("refund",refund,409)
sql(f"UPDATE exchange_card_orders SET refund_request=uuidv7() WHERE deal_id='{deal}'")
event("refund",refund)
event("refund",refund)
check_receipt(123,30001,"IncomeReturn",1)
assert sql("SELECT count(*) FROM mspos_jobs WHERE exchange_receipt IS NOT NULL AND ofd_at IS NOT NULL")=="3"
print("PASS exchange signed payment, wrong amount/transaction, partial return, duplicate callbacks and fiscal acknowledgements")
