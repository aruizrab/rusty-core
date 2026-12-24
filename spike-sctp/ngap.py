from pycrate_asn1dir import NGAP
from binascii import hexlify
P=NGAP.NGAP_PDU_Descriptions.NGAP_PDU
plmn=bytes.fromhex('00f110')
P.set_val(('initiatingMessage',{'procedureCode':21,'criticality':'reject','value':('NGSetupRequest',{'protocolIEs':[
 {'id':27,'criticality':'reject','value':('GlobalRANNodeID',('globalGNB-ID',{'pLMNIdentity':plmn,'gNB-ID':('gNB-ID',(1,32))}))},
 {'id':82,'criticality':'ignore','value':('RANNodeName','spike-gnb')},
 {'id':102,'criticality':'reject','value':('SupportedTAList',[{'tAC':b'\0\0\1','broadcastPLMNList':[{'pLMNIdentity':plmn,'tAISliceSupportList':[{'s-NSSAI':{'sST':b'\1'}}]}]}])},
 {'id':21,'criticality':'ignore','value':('PagingDRX','v128')}]})}))
req=P.to_aper()
P.set_val(('successfulOutcome',{'procedureCode':21,'criticality':'reject','value':('NGSetupResponse',{'protocolIEs':[
 {'id':1,'criticality':'reject','value':('AMFName','spike-amf')},
 {'id':96,'criticality':'reject','value':('ServedGUAMIList',[{'gUAMI':{'pLMNIdentity':plmn,'aMFRegionID':(1,8),'aMFSetID':(1,10),'aMFPointer':(0,6)}}])},
 {'id':86,'criticality':'ignore','value':('RelativeAMFCapacity',255)},
 {'id':80,'criticality':'reject','value':('PLMNSupportList',[{'pLMNIdentity':plmn,'sliceSupportList':[{'s-NSSAI':{'sST':b'\1'}}]}])}]})}))
resp=P.to_aper()
for n,b in(('REQ',req),('RESP',resp)): print(n,hexlify(b).decode())
