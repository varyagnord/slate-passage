package ru.miro.probe;

/** Single serial entry point. Grant a lease only after the external POS has handed over. */
final class SharedTerminal {
    static synchronized Shift.Action cycle(ReceiptEngine.Port port,LocalJournal journal,
            String storage,long age,ReceiptEngine.Job job,boolean paper)throws Exception{
        ShiftLease lease=new ShiftLease(journal);
        long before=port.last();
        boolean opened=port.open();
        if(journal.pending()!=null || !lease.owns(storage,before,opened))return Shift.Action.REVIEW;
        Shift.Action act=ReceiptEngine.tick(port,journal,true,age,job,paper);
        if(act==Shift.Action.OPEN || act==Shift.Action.CLOSE || act==Shift.Action.ACCEPT){
            if(port.open()!=(act!=Shift.Action.CLOSE) || !port.idle())return Shift.Action.REVIEW;
            lease.advance(storage,before,opened,port.last(),port.open());
        }
        return act;
    }
}
