/**
 * The Tangent case component's server side: it signs the context the component hands to the
 * Tangent page. The context is an HS256 JWT over
 * {iss: "salesforce", ticket: <case id>, email, name, perm, iat, exp}, signed with the shared
 * secret kept in the protected custom setting Tangent Settings (the same value is saved with the
 * Salesforce connection in Tangent). `perm` is the user's Tangent permission set, read from the
 * custom permissions each set grants:
 *
 *   Tangent Admin          Tangent_Configure, Tangent_Create, Tangent_Link  -> admin
 *   Tangent Create Issues  Tangent_Create, Tangent_Link                     -> create
 *   Tangent Link Only      Tangent_Link                                     -> link
 *
 * Tangent enforces what each may do; without one of them, no context is signed.
 */
public with sharing class TangentCaseController {
    @TestVisible static final Integer TTL_SECONDS = 600;
    @TestVisible static Long nowOverride;

    @AuraEnabled
    public static Map<String, Object> context(Id caseId) {
        Tangent_Settings__c settings = Tangent_Settings__c.getOrgDefaults();
        if (settings == null || String.isBlank(settings.Server_URL__c) || String.isBlank(settings.App_Secret__c)) {
            throw new AuraHandledException('Tangent is not set up yet: a Salesforce admin enters the Tangent address and shared secret in Setup › Custom Settings › Tangent Settings.');
        }
        String perm = permission();
        if (perm == null) {
            throw new AuraHandledException('You have no Tangent permission set. Ask a Salesforce admin for Tangent Admin, Tangent Create Issues or Tangent Link Only.');
        }
        if (caseId == null || caseId.getSObjectType() != Case.SObjectType) {
            throw new AuraHandledException('Tangent works on case pages.');
        }
        // Only a case this user may read.
        List<Case> cases = [SELECT Id FROM Case WHERE Id = :caseId WITH USER_MODE LIMIT 1];
        if (cases.isEmpty()) {
            throw new AuraHandledException('This case could not be read.');
        }
        Long now = nowOverride != null ? nowOverride : Datetime.now().getTime() / 1000;
        Map<String, Object> claims = new Map<String, Object>{
            'iss' => 'salesforce',
            'ticket' => String.valueOf(cases[0].Id),
            'email' => UserInfo.getUserEmail(),
            'name' => UserInfo.getName(),
            'perm' => perm,
            'iat' => now,
            'exp' => now + TTL_SECONDS
        };
        return new Map<String, Object>{
            'server' => settings.Server_URL__c.removeEnd('/'),
            'context' => sign(claims, settings.App_Secret__c),
            'caseId' => String.valueOf(cases[0].Id)
        };
    }

    /** The user's Tangent permission set, strongest first; null without one. */
    @TestVisible
    static String permission() {
        if (FeatureManagement.checkPermission('Tangent_Configure')) return 'admin';
        if (FeatureManagement.checkPermission('Tangent_Create')) return 'create';
        if (FeatureManagement.checkPermission('Tangent_Link')) return 'link';
        return null;
    }

    @TestVisible
    static String sign(Map<String, Object> claims, String secret) {
        String header = base64Url(Blob.valueOf('{"alg":"HS256","typ":"JWT"}'));
        String payload = base64Url(Blob.valueOf(JSON.serialize(claims)));
        Blob mac = Crypto.generateMac('hmacSHA256', Blob.valueOf(header + '.' + payload), Blob.valueOf(secret));
        return header + '.' + payload + '.' + base64Url(mac);
    }

    @TestVisible
    static String base64Url(Blob b) {
        return EncodingUtil.base64Encode(b).replace('+', '-').replace('/', '_').replace('=', '');
    }
}
