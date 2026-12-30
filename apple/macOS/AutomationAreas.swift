import Foundation

/// Automation verbs that feature areas add. Each area keeps its verbs in its own file,
/// `Automation+<Area>.swift`, as `extension Automation { func <area>Verb(_ command: String, _ arg: String) async -> String? }`
/// returning nil for commands it does not own, and adds one line to `handlers` below.
extension Automation {
    func areaVerb(_ command: String, _ arg: String) async -> String? {
        let handlers: [(String, String) async -> String?] = [
            { await self.menusVerb($0, $1) },  // Automation+Menus.swift (menus, pickers and popovers)
            { await self.documentsVerb($0, $1) },
            { await self.lookWorkVerb($0, $1) },  // Automation+LookWork.swift (look pass: work)
            { await self.lookLocalVerb($0, $1) },  // Automation+LookLocal.swift (look pass round 2: local)
            { await self.lookRound3Verb($0, $1) },  // Automation+LookRound3.swift (look pass round 3)
            { await self.lookRound4Verb($0, $1) },  // Automation+LookRound4.swift (look pass round 4)
            { await self.lookRound5Verb($0, $1) },  // Automation+LookRound5.swift (look pass round 5)
            { await self.lookRound6Verb($0, $1) },  // Automation+LookRound6.swift (look pass round 6)
            { await self.lookRound7Verb($0, $1) },  // Automation+LookRound7.swift (look pass round 7)
            { await self.aiAgentsVerb($0, $1) },  // Automation+AIAgents.swift (wave 31)
            { await self.aiWritingVerb($0, $1) },  // Automation+AIWriting.swift (wave 32)
            { await self.launchVerb($0, $1) },
            { await self.docCollabVerb($0, $1) },
            { await self.propertiesVerb($0, $1) },
            { await self.filtersVerb($0, $1) },
            { await self.projectsVerb($0, $1) },
            { await self.adminVerb($0, $1) },
            { await self.intakeVerb($0, $1) },
            { await self.attachmentsVerb($0, $1) },
            { await self.labelsVerb($0, $1) },
            { await self.relationsVerb($0, $1) },
            { await self.cyclesVerb($0, $1) },
            { await self.triageVerb($0, $1) },
            { await self.fixLabelsVerb($0, $1) },
            { await self.integrationsVerb($0, $1) },
            { await self.supportVerb($0, $1) },
            { await self.monitoringVerb($0, $1) },
            { await self.dataExportVerb($0, $1) },
            { await self.jiraVerb($0, $1) },
            { await self.apiAccessVerb($0, $1) },
            { await self.updatesVerb($0, $1) },
            { await self.composerVerb($0, $1) },
            { await self.teamsVerb($0, $1) },
            { await self.subTeamsVerb($0, $1) },
            { await self.inboxVerb($0, $1) },
            { await self.searchVerb($0, $1) },
            { await self.backgroundVerb($0, $1) },  // Automation+Background.swift
            { self.accessibilityVerb($0, $1) },  // Automation+Accessibility.swift
            { await self.boardVerb($0, $1) },
            { await self.projectPageVerb($0, $1) },
            { await self.initiativesVerb($0, $1) },
            { await self.initiativeTreeVerb($0, $1) },
            { await self.lifecycleVerb($0, $1) },
            { await self.savedViewsVerb($0, $1) },
            { await self.viewEditorVerb($0, $1) },  // Automation+ViewEditor.swift
            { await self.commentsVerb($0, $1) },
            { await self.keyboardNavVerb($0, $1) },
            { await self.editorBlocksVerb($0, $1) },
            { await self.codeHostVerb($0, $1) },
            { await self.gitHubVerb($0, $1) },
            { await self.gitHubIssueSyncVerb($0, $1) },
            { await self.gitLabVerb($0, $1) },
            { await self.figmaVerb($0, $1) },
            { await self.doopVerb($0, $1) },
            { await self.accountVerb($0, $1) },
            { await self.projectViewsVerb($0, $1) },
            { await self.aiGatewayVerb($0, $1) },
            { await self.importsVerb($0, $1) },
            { await self.slackVerb($0, $1) },
            { await self.chatConnectorsVerb($0, $1) },
            { await self.workspaceVerb($0, $1) },
            { await self.agentVerb($0, $1) },
            { await self.agentSkillsVerb($0, $1) },
            { await self.projectTemplatesVerb($0, $1) },
            { await self.notificationsVerb($0, $1) },
            { await self.automationsVerb($0, $1) },
            { await self.automationAuthoringVerb($0, $1) },
            { await self.automationAccessVerb($0, $1) },
            { await self.rulesVerb($0, $1) },
            { await self.agentAppsVerb($0, $1) },
            { await self.exportVerb($0, $1) },
            { await self.projectTaxonomyVerb($0, $1) },
            { await self.customersVerb($0, $1) },
            { await self.releasesVerb($0, $1) },
            { await self.insightsVerb($0, $1) },
            { await self.dashboardsVerb($0, $1) },
            { await self.homeVerb($0, $1) },
            { await self.reviewsVerb($0, $1) },
            { await self.prDetailVerb($0, $1) },
            { await self.diffViewerVerb($0, $1) },
            { await self.agentReviewVerb($0, $1) },
            { await self.analyticsVerb($0, $1) },
            { await self.desktopShellVerb($0, $1) },
            { await self.securityVerb($0, $1) },
            { await self.asksVerb($0, $1) },
            { await self.askEmailVerb($0, $1) },
            { await self.slackAsksVerb($0, $1) },
            { await self.pulseVerb($0, $1) },
            { await self.identityVerb($0, $1) },
            { await self.devPrefsVerb($0, $1) },
            { await self.connectorsVerb($0, $1) },
            { await self.triageAIVerb($0, $1) },
            { await self.embedsVerb($0, $1) },
            { await self.pointerDragVerb($0, $1) },  // Automation+PointerDrag.swift (sweep-issues-docs)
            { await self.sweepIssuesDocsVerb($0, $1) },  // Automation+SweepIssuesDocs.swift (sweep-issues-docs)
            { await self.lookSettingsVerb($0, $1) },  // Automation+LookSettings.swift (look pass: settings)
            { await self.lookSharedVerb($0, $1) },  // Automation+LookShared.swift (look pass round 2: shared)
        ]
        for h in handlers {
            if let r = await h(command, arg) { return r }
        }
        return nil
    }
}
