package com.multisoft.drivers.fiscalcore;
import com.multisoft.drivers.fiscalcore.IExceptionCallback;
// Read-only subset. Explicit IDs from MultiSoft IFiscalCore v1, never renumber.
interface IFiscalCore {
    String GetAidlVersion() = 0;
    boolean IsReady() = 2;
    String GetFiscalModuleVersion(IExceptionCallback cb) = 5;
    String GetTaxId(IExceptionCallback cb) = 10;
    int FNGetState(IExceptionCallback cb) = 12;
    int FNGetWarningFlags(IExceptionCallback cb) = 13;
    int FNGetCurrentDocType(IExceptionCallback cb) = 14;
    int FNGetLastFDNumber(IExceptionCallback cb) = 19;
    String FNGetLifetime(IExceptionCallback cb) = 20;
    int FNGetRegistrationsMade(IExceptionCallback cb) = 21;
    int GetDayState(IExceptionCallback cb) = 30;
    int OFDGetQueuedMessagesCount(IExceptionCallback cb) = 26;
    String GetRegistrationParameter(int number, int tag, IExceptionCallback cb) = 156;
    int FNGetOpModeByNum(int number, IExceptionCallback cb) = 128;
    int GetAgentTag(IExceptionCallback cb) = 142;
    int FNGetFnFfdVersion(IExceptionCallback cb) = 169;
    int GetCurrentFfdVersion(IExceptionCallback cb) = 188;
    int GetKktFfdVersion(IExceptionCallback cb) = 190;
    String FNGetSoftwareVersion(IExceptionCallback cb) = 17;
    int FNGetFirmwareType(IExceptionCallback cb) = 18;
    int FNGetRegistrationsLeft(IExceptionCallback cb) = 22;
    void QueryFiscalDocInfo(int number, IExceptionCallback cb) = 65;
    int FDI_GetDocType(IExceptionCallback cb) = 66;
    boolean FDI_GetConfirmFromOFD(IExceptionCallback cb) = 67;
    long FNGetLastFiscalSign(IExceptionCallback cb) = 124;
    long FDI_GetFiscalSign() = 137;
    String GetKktVersion(IExceptionCallback cb) = 189;
    boolean IsKktBlocked(IExceptionCallback cb) = 220;
}
