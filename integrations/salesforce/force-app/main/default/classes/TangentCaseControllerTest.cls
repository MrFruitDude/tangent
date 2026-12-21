@IsTest
private class TangentCaseControllerTest {
    @IsTest
    static void signsAContextTheTangentServerAccepts() {
        // The Tangent server (server/src/support/sidebar.rs) checks HS256 over the header and
        // payload exactly as sent, so the header must be the standard one and the signature the
        // HMAC of those two parts.
        Map<String, Object> claims = new Map<String, Object>{ 'iss' => 'salesforce', 'ticket' => '500Hs00001AbCdEIAQ' };
        String token = TangentCaseController.sign(claims, 'sf-app-secret');
        List<String> parts = token.split('\\.');
        System.assertEquals(3, parts.size());
        System.assertEquals('eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9', parts[0]);
        Blob mac = Crypto.generateMac('hmacSHA256', Blob.valueOf(parts[0] + '.' + parts[1]), Blob.valueOf('sf-app-secret'));
        System.assertEquals(TangentCaseController.base64Url(mac), parts[2]);
    }

    @IsTest
    static void refusesWithoutSettings() {
        Case c = new Case(Subject = 'Sync stops');
        insert c;
        try {
            TangentCaseController.context(c.Id);
            System.assert(false, 'expected an error');
        } catch (AuraHandledException e) {
            System.assert(e.getMessage() != null);
        }
    }

    @IsTest
    static void signsForAPermittedUser() {
        insert new Tangent_Settings__c(SetupOwnerId = UserInfo.getOrganizationId(), Server_URL__c = 'https://tangent.example/', App_Secret__c = 'sf-app-secret');
        Case c = new Case(Subject = 'Sync stops');
        insert c;
        PermissionSet ps = [SELECT Id FROM PermissionSet WHERE Name = 'Tangent_Link_Only' LIMIT 1];
        insert new PermissionSetAssignment(AssigneeId = UserInfo.getUserId(), PermissionSetId = ps.Id);
        TangentCaseController.nowOverride = 1000;
        Map<String, Object> r = TangentCaseController.context(c.Id);
        System.assertEquals('https://tangent.example', r.get('server'));
        String payload = ((String) r.get('context')).split('\\.')[1];
        while (Math.mod(payload.length(), 4) != 0) payload += '=';
        Map<String, Object> claims = (Map<String, Object>) JSON.deserializeUntyped(EncodingUtil.base64Decode(payload.replace('-', '+').replace('_', '/')).toString());
        System.assertEquals('link', claims.get('perm'));
        System.assertEquals(String.valueOf(c.Id), claims.get('ticket'));
        System.assertEquals(1600, claims.get('exp'));
    }
}
